//! Receiving side: connects (by discovered name or address), decodes, and
//! reconnects automatically.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ferrous_core::VideoFrame;
use parking_lot::{Condvar, Mutex};

use crate::codec::{self, LosslessDecoder};
use crate::discovery;
use crate::native;
use crate::protocol::{self, kind, Cipher, CodecKind, Hello};
use crate::quality::{LinkQuality, QualityWindow};
use crate::timing::{Clock, FrameStamp, LatencySummary, LatencyWindow, DISPLAY_LATE_US};

pub type AudioSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// Live numbers for the UI, the stats dock and the B11 latency budget.
///
/// # Receive-path timing (B11)
///
/// Three local stages are stamped on one monotonic clock per receiver:
/// socket read (`last_received_us`) → decode complete (`last_decoded_us`) → handed to the consumer
/// (`last_displayed_us`). The last displayed picture's three stamps are kept together in
/// `last_frame_*`, and rolling p50/p95 windows are available through
/// [`ReceiverStats::recv_to_decode_percentiles`], [`ReceiverStats::recv_to_display_percentiles`]
/// and [`ReceiverStats::decode_to_display_percentiles`]. None of these stamps cross the wire and
/// the sender's wall-clock timestamps are never subtracted from them (see `timing.rs` for the
/// clock-domain rules).
///
/// The counters are `frames_received`, `frames_decoded`, `frames_displayed`, `frames_dropped`,
/// `frames_late` and `frames_idle_skipped` (pictures not decoded because nothing was drawing the
/// source, C5); [`ReceiverStats::stats_line`] formats them with p50/p95. [`AudioSink`] chunks the
/// playout line had to drop are counted in `audio_chunks_dropped` (C9). Timing is on by default;
/// `FERROUS_LINK_STATS=0` disables it for zero-cost operation, and `FERROUS_PERF_LOG=1` logs the
/// summary every five seconds through the usual perf-log mechanism.
///
/// # Connection quality
///
/// [`ReceiverStats::quality_snapshot`] returns the other half of "why does this link look bad" over
/// the last 300 frames: arrival jitter (p95 and standard deviation), missing frame slots, reordered
/// frames, late pictures and decode p50/p95/p99. Nothing in it crosses the wire: the receiver uses
/// the sender's per-frame dispatch timestamp and its own monotonic arrival stamp. `quality.rs`
/// documents exactly what counts as lost, reordered, late or jittery (and why TCP makes transmission
/// loss show up as jitter rather than missing frames). [`ReceiverStats::reset_quality`] starts a
/// fresh window; a new session does that automatically.
///
/// To build one end-to-end B11 number on the engine side: start with the sender's capture stamp,
/// add compose + encode + output queue time, estimate the network leg with the existing PING/PONG
/// clock offset (`min(receive - send)` over a window, as `Pacer` does), then add
/// `recv_to_display` p50/p95 from here plus the consumer's own post-hand-off stages. Report p50 and
/// p95 separately; do not add sender and receiver raw timestamps without that offset.
pub struct ReceiverStats {
    pub connected: AtomicBool,
    pub sender_name: Mutex<String>,
    pub codec: Mutex<String>,
    pub kbps: AtomicU32,
    pub fps: AtomicU32,
    /// One-way latency estimate in ms (sender capture timestamp to decoded/displayed, using the
    /// PING/PONG clock offset). This is the pacer's *scheduled* number, refreshed when a picture is
    /// queued and sampled by callers at their own rate (the soak reads it at 1 Hz), so it under-reads
    /// the real hand-off by up to one consumer tick. [`ReceiverStats::handoff_latency`] samples the
    /// same estimate per picture, at the moment the consumer actually takes it. The B11
    /// receive-path timings below use a local monotonic clock instead and never mix clock domains.
    pub latency_ms: AtomicU32,
    pub rtt_ms: AtomicU32,
    /// Video frames accepted for presentation (kept for the UI and older consumers). This includes
    /// `REPEAT` messages, so on a static scene it tracks the sender's frame cadence.
    pub frames: AtomicU64,
    pub decode_errors: AtomicU64,
    pub error: Mutex<Option<String>>,

    /// Video messages read off the socket (JPEG/lossless `VIDEO`, or decoded pictures for the
    /// hardware `STREAM` codec, whose transport chunks are not frames).
    pub frames_received: AtomicU64,
    /// Pictures a decoder produced successfully.
    pub frames_decoded: AtomicU64,
    /// New pictures handed to the consumer by `latest_frame`/`latest_nv12_frame` (a picture is
    /// counted once, not once per render tick).
    pub frames_displayed: AtomicU64,
    /// Pictures discarded before display (decode failure, decoder backlog, timeline overflow, or
    /// superseded by a newer due picture in the same tick).
    pub frames_dropped: AtomicU64,
    /// Pictures that missed their due time (pacer moved them forward, or the consumer handed them
    /// out more than 5 ms after they were due).
    pub frames_late: AtomicU64,
    /// Pictures the receiver did not decode because nothing asked for a picture for a second (C5):
    /// the source is configured but not being drawn. They are also counted in `frames_dropped`;
    /// this counter attributes the subset that skipped the decoder entirely.
    pub frames_idle_skipped: AtomicU64,
    /// Polls that were handed the picture the previous poll already got (the same timeline serial):
    /// no new picture had come due. Normal when the consumer polls faster than the link; a burst
    /// after a disconnect would mean a picture outlived the connection (the soak's stale-frame gate).
    pub stale_frame_polls: AtomicU64,
    /// Audio chunks the playout line discarded to keep A/V latency bounded (the 0.4 s / 64 000
    /// sample queue caps, or a due time too far in the future). Cumulative across sessions; the
    /// counter C9 was missing, so an audio gap can be explained instead of guessed at.
    pub audio_chunks_dropped: AtomicU64,

    /// How long the *current* session has been connected (0 when not connected). The monotonic start
    /// instant is also what [`ReceiverStats::connected_secs`] subtracts; it is cleared on disconnect.
    connected_since: Mutex<Option<Instant>>,
    /// Time from the start of a connection attempt (resolve + TCP connect + handshake) to the first
    /// message of the session, ms. Latched per connection.
    pub connect_ms: AtomicU32,
    /// Time from the end of the previous session to this session's first message, ms (includes the
    /// fixed reconnect retry interval). Latched per reconnection; 0 until the first one.
    pub reconnect_ms: AtomicU32,
    /// Successful connections after the first one (every one of them latches `reconnect_ms`).
    pub reconnects: AtomicU64,
    /// Sessions that had reached a live session (the first message arrived) and then ended while the
    /// receiver was not being stopped: a sender restart, a cable pull, a watchdog timeout. A session
    /// that never connected (refused, wrong PIN, protocol mismatch) is a failed attempt, not a
    /// disconnect.
    pub unexpected_disconnects: AtomicU64,

    /// Most recent receive-stage stamp (receiver monotonic clock, µs).
    pub last_received_us: AtomicU64,
    /// Most recent decode-complete stamp (receiver monotonic clock, µs).
    pub last_decoded_us: AtomicU64,
    /// Most recent display/hand-off stamp (receiver monotonic clock, µs).
    pub last_displayed_us: AtomicU64,
    /// The three stamps (plus the pacer's due time) of the last picture that was displayed.
    pub last_frame_received_us: AtomicU64,
    pub last_frame_decoded_us: AtomicU64,
    pub last_frame_due_us: AtomicU64,
    pub last_frame_displayed_us: AtomicU64,

    /// When false, none of the counters/rings above are touched: measuring costs one relaxed load.
    timing_enabled: AtomicBool,
    recv_to_decode: LatencyWindow,
    recv_to_display: LatencyWindow,
    decode_to_display: LatencyWindow,
    /// End-to-end picture latency at the actual hand-off: the pacer's scheduled latency plus how
    /// much later the consumer took the picture. Per picture, not the 1 Hz `latency_ms` snapshot.
    handoff: LatencyWindow,
    /// How much later than its pacer due time each picture was handed to the consumer.
    handoff_age: LatencyWindow,
    quality: QualityWindow,
}

impl Default for ReceiverStats {
    fn default() -> Self {
        Self {
            connected: AtomicBool::new(false),
            sender_name: Mutex::new(String::new()),
            codec: Mutex::new(String::new()),
            kbps: AtomicU32::new(0),
            fps: AtomicU32::new(0),
            latency_ms: AtomicU32::new(0),
            rtt_ms: AtomicU32::new(0),
            frames: AtomicU64::new(0),
            decode_errors: AtomicU64::new(0),
            error: Mutex::new(None),
            frames_received: AtomicU64::new(0),
            frames_decoded: AtomicU64::new(0),
            frames_displayed: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
            frames_late: AtomicU64::new(0),
            frames_idle_skipped: AtomicU64::new(0),
            stale_frame_polls: AtomicU64::new(0),
            audio_chunks_dropped: AtomicU64::new(0),
            connected_since: Mutex::new(None),
            connect_ms: AtomicU32::new(0),
            reconnect_ms: AtomicU32::new(0),
            reconnects: AtomicU64::new(0),
            unexpected_disconnects: AtomicU64::new(0),
            last_received_us: AtomicU64::new(0),
            last_decoded_us: AtomicU64::new(0),
            last_displayed_us: AtomicU64::new(0),
            last_frame_received_us: AtomicU64::new(0),
            last_frame_decoded_us: AtomicU64::new(0),
            last_frame_due_us: AtomicU64::new(0),
            last_frame_displayed_us: AtomicU64::new(0),
            timing_enabled: AtomicBool::new(true),
            recv_to_decode: LatencyWindow::default(),
            recv_to_display: LatencyWindow::default(),
            decode_to_display: LatencyWindow::default(),
            handoff: LatencyWindow::default(),
            handoff_age: LatencyWindow::default(),
            quality: QualityWindow::default(),
        }
    }
}

impl ReceiverStats {
    /// Turns receive-path timing on or off. Off means no stamps, counters or ring writes: the
    /// per-frame cost is one relaxed atomic load. `LinkReceiver::start` sets this from
    /// `FERROUS_LINK_STATS` (on by default; `0`/`false` disables).
    pub fn set_timing_enabled(&self, on: bool) {
        self.timing_enabled.store(on, Ordering::Relaxed);
    }

    pub fn timing_enabled(&self) -> bool {
        self.timing_enabled.load(Ordering::Relaxed)
    }

    /// The last 300 frames of connection quality: jitter, missing slots, reorders, late pictures and
    /// decode p50/p95/p99. See `quality.rs` for the definitions and [`LinkQuality::summary`] for a
    /// one-line form. Cheap enough for a timer or the stats dock; not for a per-frame call.
    pub fn quality_snapshot(&self) -> LinkQuality {
        self.quality.snapshot()
    }

    /// Forgets the quality window (the latency percentiles and lifetime counters stay). Called when a
    /// new session starts; the UI may call it when the user asks for fresh numbers.
    pub fn reset_quality(&self) {
        self.quality.reset();
    }

    /// Starts a session's quality window at the link's advertised frame rate.
    pub(crate) fn begin_quality(&self, fps: u32) {
        self.quality.set_frame_rate(fps);
        self.quality.reset();
    }

    /// One frame message reached the socket thread. `ts_us` is the sender's dispatch stamp, which
    /// gives the frame's slot in the sender's cadence; `arrived_us` is the local monotonic read time.
    /// Allocation-free; ignored when timing is off.
    #[inline]
    pub(crate) fn record_arrival(&self, ts_us: u64, arrived_us: u64) {
        if !self.timing_enabled() {
            return;
        }
        self.quality.record_arrival(ts_us, arrived_us);
    }

    /// One video message reached the receive path. Allocation-free.
    #[inline]
    pub(crate) fn record_received(&self) {
        if !self.timing_enabled() {
            return;
        }
        self.frames_received.fetch_add(1, Ordering::Relaxed);
    }

    /// One decoder produced pixels at `decoded_us`, from a message received at `received_us`.
    /// Allocation-free.
    #[inline]
    pub(crate) fn record_decode(&self, received_us: u64, decoded_us: u64) {
        if !self.timing_enabled() {
            return;
        }
        self.frames_decoded.fetch_add(1, Ordering::Relaxed);
        self.last_received_us.store(received_us, Ordering::Relaxed);
        self.last_decoded_us.store(decoded_us, Ordering::Relaxed);
        let decode_us = decoded_us.saturating_sub(received_us);
        self.recv_to_decode.record(decode_us);
        self.quality.record_decode(decode_us);
    }

    /// One picture was discarded before it reached the consumer.
    #[inline]
    pub(crate) fn record_dropped(&self) {
        if !self.timing_enabled() {
            return;
        }
        self.frames_dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// One picture was not decoded because nothing was drawing the source (C5). It is dropped like
    /// any other unshown picture, and attributed separately so an idle source is not read as errors.
    #[inline]
    pub(crate) fn record_idle_skip(&self) {
        if !self.timing_enabled() {
            return;
        }
        self.frames_dropped.fetch_add(1, Ordering::Relaxed);
        self.frames_idle_skipped.fetch_add(1, Ordering::Relaxed);
    }

    /// A poll was handed the same picture (timeline serial) as the previous poll. Allocation-free.
    #[inline]
    pub(crate) fn record_stale_poll(&self) {
        if !self.timing_enabled() {
            return;
        }
        self.stale_frame_polls.fetch_add(1, Ordering::Relaxed);
    }

    /// A connection attempt reached its first message: latch how long it took, start the session's
    /// connected clock, and count it as a reconnection when a previous session had ended.
    pub(crate) fn record_connected(
        &self,
        now: Instant,
        attempt_start: Instant,
        reconnect_from: Option<Instant>,
    ) {
        self.connect_ms.store(
            millis_u32(now.saturating_duration_since(attempt_start)),
            Ordering::Relaxed,
        );
        *self.connected_since.lock() = Some(now);
        if let Some(from) = reconnect_from {
            self.reconnect_ms.store(
                millis_u32(now.saturating_duration_since(from)),
                Ordering::Relaxed,
            );
            self.reconnects.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The session ended (any reason): the connected clock stops here. The caller decides whether
    /// the end counts as an [`ReceiverStats::unexpected_disconnects`] event.
    pub(crate) fn mark_disconnected(&self) {
        self.connected.store(false, Ordering::Relaxed);
        *self.connected_since.lock() = None;
    }

    /// Seconds the current session has been connected, 0 when it is not. Read by the UI; not a
    /// measurement of the socket, just the monotonic time since the first message of the session.
    pub fn connected_secs(&self) -> u64 {
        if !self.connected.load(Ordering::Relaxed) {
            return 0;
        }
        let since = *self.connected_since.lock();
        since.map_or(0, |since| since.elapsed().as_secs())
    }

    /// A new picture was handed to the consumer at `displayed_us`. Called from `Timeline`, never
    /// from the socket/decode hot loop. Allocation-free.
    #[inline]
    pub(crate) fn record_displayed(&self, stamp: &FrameStamp, displayed_us: u64) {
        if !self.timing_enabled() {
            return;
        }
        self.frames_displayed.fetch_add(1, Ordering::Relaxed);
        self.last_displayed_us
            .store(displayed_us, Ordering::Relaxed);
        self.last_frame_received_us
            .store(stamp.received_us, Ordering::Relaxed);
        self.last_frame_decoded_us
            .store(stamp.decoded_us, Ordering::Relaxed);
        self.last_frame_due_us
            .store(stamp.due_us, Ordering::Relaxed);
        self.last_frame_displayed_us
            .store(displayed_us, Ordering::Relaxed);
        if stamp.received_us != 0 {
            self.recv_to_display
                .record(displayed_us.saturating_sub(stamp.received_us));
        }
        if stamp.decoded_us != 0 {
            self.decode_to_display
                .record(displayed_us.saturating_sub(stamp.decoded_us));
        }
        // The pacer's scheduled latency is measured to the *due* time; the consumer takes the
        // picture on its next tick, so this is how late it actually was handed over. Both series
        // are per picture, which is what the soak enforces on.
        let age_us = displayed_us.saturating_sub(stamp.due_us);
        self.handoff_age.record(age_us);
        self.handoff
            .record(stamp.sched_lat_us.saturating_add(age_us));
        let late = stamp.late || age_us > DISPLAY_LATE_US;
        if late {
            self.frames_late.fetch_add(1, Ordering::Relaxed);
        }
        // The quality window counts pictures handed over late (same rule as frames_late).
        self.quality.record_presented(late);
    }

    /// `(p50, p95)` receive→decode-complete in microseconds over the rolling window.
    pub fn recv_to_decode_percentiles(&self) -> Option<(u64, u64)> {
        self.recv_to_decode.percentiles()
    }

    /// `(p50, p95)` receive→handed-to-consumer in microseconds over the rolling window.
    pub fn recv_to_display_percentiles(&self) -> Option<(u64, u64)> {
        self.recv_to_display.percentiles()
    }

    /// `(p50, p95)` decode-complete→handed-to-consumer in microseconds over the rolling window.
    pub fn decode_to_display_percentiles(&self) -> Option<(u64, u64)> {
        self.decode_to_display.percentiles()
    }

    /// End-to-end picture latency at the moment the consumer actually took the picture.
    ///
    /// `latency_ms` is a caller-sampled snapshot of the pacer's *scheduled* time, so it under-reads
    /// the real hand-off by however long the consumer took to poll (0…1 tick, ~8 ms mean at 60 Hz).
    /// This window samples every displayed picture instead: the pacer's scheduled latency plus that
    /// lateness. `p50_us`/`p95_us`/`max_us` cover the newest 512 pictures (so a startup transient
    /// rolls out); `samples` is the lifetime count. On the FFmpeg stream path (no per-frame sender
    /// timestamp) the scheduled part is 0, so it is the poll lateness only; use `recv_to_display`
    /// there.
    pub fn handoff_latency(&self) -> Option<LatencySummary> {
        self.handoff.summary()
    }

    /// How much later than its pacer due time each picture was handed to the consumer (µs,
    /// per picture). This is the part `recv_to_display` adds on top of the pacer's schedule.
    pub fn handoff_age(&self) -> Option<LatencySummary> {
        self.handoff_age.summary()
    }

    /// One line with the receive-path counters, p50/p95 timings and the quality window. Formats
    /// (allocates) only when called, e.g. from the perf-log timer or the UI.
    pub fn stats_line(&self) -> String {
        let (d50, d95) = self.recv_to_decode_percentiles().unwrap_or((0, 0));
        let (p50, p95) = self.recv_to_display_percentiles().unwrap_or((0, 0));
        let handoff = self.handoff_latency().unwrap_or_default();
        format!(
            "frames recv {} dec {} disp {} drop {} late {} idle {} stale {} | recv->decode p50 {:.2} ms / p95 {:.2} ms | recv->display p50 {:.2} ms / p95 {:.2} ms | handoff p50 {:.2} ms / p95 {:.2} ms / max {:.2} ms ({} samples) | audio dropped {} | {}",
            self.frames_received.load(Ordering::Relaxed),
            self.frames_decoded.load(Ordering::Relaxed),
            self.frames_displayed.load(Ordering::Relaxed),
            self.frames_dropped.load(Ordering::Relaxed),
            self.frames_late.load(Ordering::Relaxed),
            self.frames_idle_skipped.load(Ordering::Relaxed),
            self.stale_frame_polls.load(Ordering::Relaxed),
            d50 as f64 / 1000.0,
            d95 as f64 / 1000.0,
            p50 as f64 / 1000.0,
            p95 as f64 / 1000.0,
            handoff.p50_us as f64 / 1000.0,
            handoff.p95_us as f64 / 1000.0,
            handoff.max_us as f64 / 1000.0,
            handoff.samples,
            self.audio_chunks_dropped.load(Ordering::Relaxed),
            self.quality.snapshot().summary(),
        )
    }

    /// Writes one `FERROUS_PERF_LOG` line (the same opt-in mechanism as the engine and outputs).
    pub fn log_perf(&self, label: &str) {
        if !self.timing_enabled()
            || (self.frames_decoded.load(Ordering::Relaxed) == 0
                && self.frames_displayed.load(Ordering::Relaxed) == 0)
        {
            return;
        }
        log::info!("perf: link {label}: {}", self.stats_line());
    }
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
    clock: Clock,
    queue: std::collections::VecDeque<(u64, Option<VideoFrame>, FrameStamp)>,
    current: Option<(VideoFrame, FrameStamp)>,
    stats: Option<Arc<ReceiverStats>>,
    next_seq: u64,
    handed_seq: Option<u64>,
    /// Bumped by [`Timeline::clear`]. A `PlayOut` remembers the session it first showed a picture
    /// in and drops pictures once it belongs to an older one: a decoder thread that outlives its
    /// session (see `StreamSink`) must not repaint the next session's timeline with stale frames.
    session: u64,
    /// When a consumer last asked for a picture (`take_due`), on the local clock; `None` until the
    /// first ask. The source being drawn is the only thing that keeps decoding worth doing, so this
    /// is the idle state: see [`Timeline::trim_idle`] and [`IDLE_AFTER_US`].
    last_take_us: Option<u64>,
}

/// More waiting than this means nobody is taking frames (the source isn't
/// on screen): drop the oldest rather than hold seconds of video. The jitter delay never exceeds 150 ms
/// (9 to 22 frames at 60 to 144 fps), so 32 never costs a live picture, and a 1080p picture is 3 MB (NV12)
/// to 8 MB (BGRA): the old 240 held up to 2 GB when a Link source was running but not drawn.
const TIMELINE_MAX: usize = 32;

/// A consumer that has not asked for a picture for this long has stopped drawing the source. At that
/// point the ring is trimmed to one picture and the JPEG receive path skips the decode entirely (C5):
/// an un-drawn 1080p Link source used to hold ~265 MB and decode 60 pictures a second for nobody.
const IDLE_AFTER_US: u64 = 1_000_000;

impl Timeline {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_stats(None)
    }

    /// The receive-path timing counters are updated when a new picture is handed out.
    pub(crate) fn with_stats(stats: Option<Arc<ReceiverStats>>) -> Self {
        Self {
            clock: Clock::new(),
            queue: Default::default(),
            current: None,
            stats,
            next_seq: 0,
            handed_seq: None,
            session: 0,
            last_take_us: None,
        }
    }

    /// Microseconds on the local presentation clock.
    pub(crate) fn now_us(&self) -> u64 {
        self.clock.now_us()
    }

    /// Nobody has asked for a picture for [`IDLE_AFTER_US`]: the source is not being drawn.
    fn idle(&self, now: u64) -> bool {
        self.last_take_us
            .is_none_or(|t| now.saturating_sub(t) > IDLE_AFTER_US)
    }

    /// Releases all but the picture a resume poll would show, when nobody is drawing the source.
    /// Returns true while idle, so the receive loop can also skip decoding.
    ///
    /// The newest waiting picture is kept as `current` (one full frame), every older one is counted
    /// in `frames_dropped`, and the retained picture it replaces is counted only if it was never
    /// handed to the consumer (the last displayed picture is not a drop). A consumer that comes back
    /// gets that picture on its next tick and the normal cadence from the next decoded frame, so
    /// nothing goes permanently black.
    pub(crate) fn trim_idle(&mut self) -> bool {
        if !self.idle(self.now_us()) {
            return false;
        }
        let mut newest: Option<(VideoFrame, FrameStamp)> = None;
        while let Some((_, frame, stamp)) = self.queue.pop_front() {
            let Some(f) = frame else { continue };
            if newest.replace((f, stamp)).is_some() {
                if let Some(stats) = &self.stats {
                    stats.record_dropped();
                }
            }
        }
        if let Some(newest) = newest {
            if let Some((_, old)) = self.current.take() {
                if self.handed_seq != Some(old.seq) {
                    if let Some(stats) = &self.stats {
                        stats.record_dropped();
                    }
                }
            }
            self.current = Some(newest);
        }
        true
    }

    /// `frame: None` repeats the picture already showing.
    fn push(&mut self, due: u64, frame: Option<VideoFrame>, mut stamp: FrameStamp) {
        stamp.due_us = due;
        stamp.seq = self.next_seq;
        self.next_seq += 1;
        self.queue.push_back((due, frame, stamp));
        if self.idle(self.now_us()) {
            // Nobody is drawing the source (C5): keep only the picture the next poll shows and
            // count the rest as dropped. The ring never grows past that while idle.
            self.trim_idle();
            return;
        }
        // Too much waiting means nobody is taking frames: keep the newest old picture as the
        // fallback "current" (as before) and count the ones it superseded as dropped.
        let mut fallback: Option<(VideoFrame, FrameStamp)> = None;
        while self.queue.len() > TIMELINE_MAX {
            let (_, frame, stamp) = self.queue.pop_front().expect("len > 0");
            if let Some(f) = frame {
                if let Some((_, _)) = fallback.replace((f, stamp)) {
                    if let Some(stats) = &self.stats {
                        stats.record_dropped();
                    }
                }
            }
        }
        if fallback.is_some() {
            self.current = fallback;
        }
    }

    /// The newest frame whose time has come. `nv12_only` matches
    /// [`LinkReceiver::latest_nv12_frame`]: a picture the caller cannot take is not counted as
    /// displayed (it stays available for a later `latest_frame` call).
    /// Drops the queue and the picture that is showing. Called when the connection ends: the last
    /// frame must not outlive the link, or the receiving side keeps compositing (and streaming) a
    /// stale picture while the UI reports the old quality as healthy.
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
        self.current = None;
        self.handed_seq = None;
        // Ends the session for any decoder that still holds a `PlayOut` (see the field comment).
        self.session = self.session.wrapping_add(1);
    }

    fn take_due(&mut self, nv12_only: bool) -> Option<VideoFrame> {
        let now = self.now_us();
        // A poll arriving after the idle window is a resume: the retained picture is shown now, so
        // its old due time must not be counted as hand-off age (it would report the whole idle gap
        // as latency and trip the soak's max hand-off gate).
        let resumed = self.idle(now);
        // The consumer is drawing this source (even when it gets nothing yet): this is what keeps
        // the ring and the decoders running (see `trim_idle`).
        self.last_take_us = Some(now);
        let mut fresh = 0u32;
        while self.queue.front().is_some_and(|(due, _, _)| *due <= now) {
            let (_, frame, stamp) = self.queue.pop_front().expect("front exists");
            if let Some(f) = frame {
                if fresh > 0 {
                    // A newer picture is also due in this tick; this one is never handed out.
                    if let Some(stats) = &self.stats {
                        stats.record_dropped();
                    }
                }
                self.current = Some((f, stamp));
                fresh += 1;
            }
        }
        let (frame, stamp) = self.current.as_mut()?;
        if resumed {
            stamp.due_us = now;
        }
        if !nv12_only || frame.src_nv12.is_some() || frame.gpu.is_some() {
            if self.handed_seq != Some(stamp.seq) {
                self.handed_seq = Some(stamp.seq);
                if let Some(stats) = &self.stats {
                    stats.record_displayed(stamp, now);
                }
            } else if let Some(stats) = &self.stats {
                // The same picture as the previous poll: no new serial was handed out. A consumer
                // that polls faster than the link does this every tick by design; the counter exists
                // so a picture that outlives a disconnect (the soak's stale-frame gate) is visible.
                stats.record_stale_poll();
            }
            Some(frame.clone())
        } else {
            None
        }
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

/// Per-source-address handshake rate limit: at most [`HANDSHAKE_LIMIT`] handshakes per address per
/// [`HANDSHAKE_WINDOW`], tracking at most [`HANDSHAKE_MAX_IPS`] addresses.
///
/// This is the mechanism `docs/LINK_THREAT_MODEL.md` (L-6) and `docs/LINK_PROTOCOL_V4.md` already
/// promise ("12 attempts per 10 s per IP, on top of the 8 concurrent handshake cap") and that the
/// code did not have: without it any peer could retry a PIN guess as fast as it could
/// connect/disconnect, eight at a time.
///
/// The accept loop that must consult it lives in `sender.rs` (owned by another lane), so the
/// limiter is implemented and tested here and wired in with one call before a handshake starts:
///
/// ```ignore
/// static HANDSHAKES: OnceLock<HandshakeLimiter> = OnceLock::new();
/// if let Err(refused) = HANDSHAKES.get_or_init(HandshakeLimiter::new).check(peer.ip()) {
///     log::warn!("Ferrous Link: {}", refused.message(peer.ip()));
///     let _ = sock.shutdown(Shutdown::Both);
///     continue;
/// }
/// ```
///
/// A legitimate user who retries too fast gets [`HandshakeRefusal::message`] (check the PIN, wait
/// the stated seconds) instead of the old behaviour: a silently dropped socket that surfaced as
/// "failed to fill whole buffer". A wrong PIN now costs at most [`HANDSHAKE_LIMIT`] attempts per
/// window. The map is capped: past [`HANDSHAKE_MAX_IPS`] the longest-idle address is evicted, so a
/// flood from many addresses cannot make it grow (an evicted address may get one extra window,
/// which is the price of the bound).
pub struct HandshakeLimiter {
    inner: Mutex<HashMap<IpAddr, Attempts>>,
}

#[derive(Clone, Copy)]
struct Attempts {
    window_start: Instant,
    count: u32,
    last: Instant,
}

/// Handshakes allowed per address per [`HANDSHAKE_WINDOW`].
pub const HANDSHAKE_LIMIT: u32 = 12;
/// The window the limit is measured over.
pub const HANDSHAKE_WINDOW: Duration = Duration::from_secs(10);
/// Addresses tracked at once.
pub const HANDSHAKE_MAX_IPS: usize = 64;

/// Why a handshake was refused, and how long the peer should wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandshakeRefusal {
    pub retry_after: Duration,
}

impl HandshakeRefusal {
    /// Log line (and, where the transport allows one, the message for the peer): it must tell a
    /// legitimate user what to do rather than look like a crash.
    pub fn message(&self, ip: IpAddr) -> String {
        format!(
            "too many pairing attempts from {ip} (limit {HANDSHAKE_LIMIT} per {} s). Check the PIN \
             matches on both PCs, then try again in {} s.",
            HANDSHAKE_WINDOW.as_secs(),
            self.retry_after.as_secs().max(1),
        )
    }
}

impl std::fmt::Display for HandshakeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "too many pairing attempts; wait {} s and check the PIN",
            self.retry_after.as_secs().max(1)
        )
    }
}

impl Default for HandshakeLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl HandshakeLimiter {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Counts one handshake attempt from `ip`; `Err` while that address is over the limit.
    pub fn check(&self, ip: IpAddr) -> Result<(), HandshakeRefusal> {
        self.check_at(ip, Instant::now())
    }

    /// `check` with an explicit clock, so the window can be tested without sleeping.
    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), HandshakeRefusal> {
        let mut map = self.inner.lock();
        if !map.contains_key(&ip) && map.len() >= HANDSHAKE_MAX_IPS {
            if let Some(oldest) = map.iter().min_by_key(|(_, a)| a.last).map(|(k, _)| *k) {
                map.remove(&oldest);
            }
        }
        let entry = map.entry(ip).or_insert(Attempts {
            window_start: now,
            count: 0,
            last: now,
        });
        if now.saturating_duration_since(entry.window_start) >= HANDSHAKE_WINDOW {
            entry.window_start = now;
            entry.count = 0;
        }
        entry.last = now;
        if entry.count >= HANDSHAKE_LIMIT {
            let elapsed = now.saturating_duration_since(entry.window_start);
            return Err(HandshakeRefusal {
                retry_after: HANDSHAKE_WINDOW.saturating_sub(elapsed),
            });
        }
        entry.count += 1;
        Ok(())
    }

    /// Addresses currently tracked (never above [`HANDSHAKE_MAX_IPS`]).
    pub fn tracked(&self) -> usize {
        self.inner.lock().len()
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
        // Receive-path timing is on by default; `FERROUS_LINK_STATS=0` (or `false`) makes it a
        // zero-cost branch. Logging of the counters stays opt-in through `FERROUS_PERF_LOG`.
        let timing = std::env::var_os("FERROUS_LINK_STATS").is_none_or(|v| {
            let v = v.to_string_lossy();
            !(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false"))
        });
        stats.set_timing_enabled(timing);
        let timeline = Arc::new(Mutex::new(Timeline::with_stats(Some(stats.clone()))));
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
                // Reconnect loop. `last_ended` and `ever_connected` are what turn a bare retry into
                // observability: the time from the previous session's end to the next first message
                // is the reconnect latency (it includes the fixed retry interval), and a session
                // that had connected and then ended while we were not asked to stop is an
                // unexpected disconnect rather than a failed attempt.
                let mut last_ended: Option<Instant> = None;
                let mut ever_connected = false;
                while !st2.load(Ordering::Relaxed) {
                    let attempt_start = Instant::now();
                    let reconnect_from = if ever_connected { last_ended } else { None };
                    match resolve(&t) {
                        Some(addr) => {
                            if let Err(e) = session(
                                &addr,
                                &p,
                                &ffmpeg,
                                audio.clone(),
                                &s2,
                                &l2,
                                &st2,
                                &sm2,
                                attempt_start,
                                reconnect_from,
                            ) {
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
                    // `session` leaves `connected` true if it ever delivered a message, so read it
                    // before clearing the live state.
                    let was_connected = s2.connected.load(Ordering::Relaxed);
                    s2.mark_disconnected();
                    if was_connected {
                        ever_connected = true;
                        last_ended = Some(Instant::now());
                        if !st2.load(Ordering::Relaxed) {
                            s2.unexpected_disconnects.fetch_add(1, Ordering::Relaxed);
                        }
                    }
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
        let f = self.timeline.lock().take_due(false)?;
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
        self.timeline.lock().take_due(true)
    }

    /// The connection-quality window of this receiver (jitter, loss, late, decode percentiles).
    /// Same numbers as [`ReceiverStats::quality_snapshot`], for callers that only hold the receiver.
    pub fn quality(&self) -> LinkQuality {
        self.stats.quality_snapshot()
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

/// No PING/PONG round trip has completed yet in this session: the sender's wall clock and the
/// receiver's monotonic clock have no known offset, so a sender timestamp cannot be turned into a
/// local instant yet.
const NO_OFFSET: i64 = i64::MIN;

/// The sender-clock → local-clock mapping the video pacer is currently using, published so the audio
/// delay line can put audio on the same clock.
///
/// Video is due at `sender_ts + base + delay` on the receiver's monotonic clock (see [`Pacer`]).
/// Audio messages carry a sender wall-clock stamp in the same domain, so the identical formula
/// places a chunk against the picture instead of playing it the moment it arrives
/// (link-protocol audit #4: audio ran 1–9 frames ahead of video by exactly this delay).
struct PaceClock {
    /// The pacer's sliding-minimum transit (sender wall clock → local monotonic, µs).
    /// [`PACE_UNKNOWN`] until the pacer has seen a frame in this session.
    base_us: AtomicI64,
    /// The pacer's current jitter delay (µs).
    delay_us: AtomicI64,
}

/// No video frame has reached the pacer yet in this session.
const PACE_UNKNOWN: i64 = i64::MIN;

impl Default for PaceClock {
    fn default() -> Self {
        Self {
            base_us: AtomicI64::new(PACE_UNKNOWN),
            delay_us: AtomicI64::new(0),
        }
    }
}

/// A chunk of decoded PCM waiting for its slot in the audio clock.
struct AudioChunk {
    due_us: u64,
    samples: Vec<f32>,
}

struct AudioQueue {
    chunks: VecDeque<AudioChunk>,
    samples: usize,
}

/// Buffered audio must never cost more than this much wall time: the video pacer's delay tops out
/// at 150 ms, so 400 ms leaves room for it plus one network burst while still bounding the latency a
/// late-starting link can accumulate.
const AUDIO_QUEUE_MAX_SPAN_US: u64 = 400_000;
/// Absolute cap: 64 000 interleaved samples = 32 000 stereo frames ≈ 0.67 s at 48 kHz. Catches the
/// case where every chunk was clamped to "play now" (a stall) and so contributes no span.
const AUDIO_QUEUE_MAX_SAMPLES: usize = 64_000;
/// How long the release thread sleeps when the queue is empty or the head is far away. Sets the
/// worst case for stopping the thread (one tick).
const AUDIO_TICK: Duration = Duration::from_millis(20);

/// Audio held until its due time, then handed to the mixer from its own thread.
///
/// The due time is computed from the same `PaceClock` the presenter uses for video, so a chunk is
/// released one pacer-delay behind the picture rather than on arrival.
///
/// Bounds: [`AUDIO_QUEUE_MAX_SPAN_US`] of queued wall time and [`AUDIO_QUEUE_MAX_SAMPLES`] total
/// samples. **Overflow** (a link that started late, a sink that stopped draining) drops the oldest
/// whole chunks, so audio jumps forward and latency stays bounded instead of growing without limit.
/// A chunk whose timestamp maps further than [`AUDIO_QUEUE_MAX_SPAN_US`] into the future is dropped
/// outright (it is corrupt, or a clock step not yet re-anchored). **Underflow** (nothing due) just
/// leaves the queue empty and the mixer plays its own silence: the audio stutters, it does not
/// shift permanently. Drops are logged once at session end.
struct AudioDelay {
    line: Arc<AudioLine>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct AudioLine {
    queue: Mutex<AudioQueue>,
    ready: Condvar,
    sink: AudioSink,
    clock: Clock,
    pace: Arc<PaceClock>,
    /// One frame: the hold used before the pacer has published a mapping (the hardware stream's
    /// pacer never runs) and for a chunk that arrived without a timestamp.
    period_us: u64,
    /// Shared with [`ReceiverStats`]: every discarded chunk is visible in the UI and the soak (C9).
    stats: Arc<ReceiverStats>,
}

impl AudioDelay {
    fn start(
        sink: AudioSink,
        clock: Clock,
        fps: u32,
        pace: Arc<PaceClock>,
        stop: Arc<AtomicBool>,
        stats: Arc<ReceiverStats>,
    ) -> Self {
        let line = Arc::new(AudioLine {
            queue: Mutex::new(AudioQueue {
                chunks: VecDeque::new(),
                samples: 0,
            }),
            ready: Condvar::new(),
            sink,
            clock,
            pace,
            period_us: 1_000_000 / u64::from(fps.max(1)),
            stats,
        });
        let (line2, stop2) = (line.clone(), stop.clone());
        let thread = match thread::Builder::new()
            .name("link-audio".into())
            .spawn(move || run_audio(line2, stop2))
        {
            Ok(t) => Some(t),
            Err(e) => {
                // No delay thread: fall back to playing on arrival rather than silently losing audio.
                log::warn!("Ferrous Link: can't start the audio delay thread ({e}); audio plays on arrival");
                None
            }
        };
        Self { line, stop, thread }
    }

    /// Queues one `AUDIO` message (8-byte sender timestamp + interleaved i16 LE PCM).
    fn push(&self, p: &[u8], arrived_us: u64) {
        let samples: Vec<f32> = audio_pcm(p)
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        if samples.is_empty() {
            return;
        }
        if self.thread.is_none() {
            (self.line.sink)(&samples);
            return;
        }
        let now = self.line.clock.now_us();
        let ts = p
            .get(..8)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_be_bytes)
            .filter(|t| *t != 0);
        let due_us = match ts {
            Some(ts) => {
                let base = self.line.pace.base_us.load(Ordering::Relaxed);
                if base == PACE_UNKNOWN {
                    // No video frame has reached the pacer yet (the first burst of a session) or the
                    // hardware stream owns the picture clock: keep one frame of hold, which is the
                    // video side's minimum, instead of playing ahead of it.
                    arrived_us.saturating_add(self.line.period_us)
                } else {
                    let delay = self.line.pace.delay_us.load(Ordering::Relaxed);
                    // Already late (a stall, or audio arriving after its picture): play now.
                    (ts as i64)
                        .saturating_add(base)
                        .saturating_add(delay)
                        .max(now as i64) as u64
                }
            }
            None => arrived_us.saturating_add(self.line.period_us),
        };
        // The published base is the *minimum* transit, so a legitimate due is never more than the
        // pacer's 150 ms delay after `now`. Anything this far out is a corrupt timestamp or a clock
        // step the pacer has not re-anchored yet: drop it rather than park the queue behind it (and
        // rather than play it at an unrelated moment).
        if due_us > now.saturating_add(AUDIO_QUEUE_MAX_SPAN_US) {
            self.line
                .stats
                .audio_chunks_dropped
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut q = self.line.queue.lock();
        q.samples += samples.len();
        q.chunks.push_back(AudioChunk { due_us, samples });
        while q.chunks.len() > 1 {
            let oldest = q.chunks.front().expect("len > 1");
            let newest = q.chunks.back().expect("len > 1");
            if q.samples <= AUDIO_QUEUE_MAX_SAMPLES
                && newest.due_us.saturating_sub(oldest.due_us) <= AUDIO_QUEUE_MAX_SPAN_US
            {
                break;
            }
            let old = q.chunks.pop_front().expect("len > 1");
            q.samples -= old.samples.len();
            self.line
                .stats
                .audio_chunks_dropped
                .fetch_add(1, Ordering::Relaxed);
        }
        drop(q);
        self.line.ready.notify_one();
    }
}

impl Drop for AudioDelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.line.ready.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // The counter lives in `ReceiverStats` (C9), so it is visible in the UI/soak; this line just
        // explains a session-end total that includes any earlier session.
        let dropped = self.line.stats.audio_chunks_dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            log::debug!(
                "Ferrous Link: dropped {dropped} audio chunk(s) so far to keep A/V latency bounded ({} ms of queue)",
                AUDIO_QUEUE_MAX_SPAN_US / 1000
            );
        }
    }
}

/// The audio release loop: pop everything that is due, play it in one sink call, otherwise wait for
/// the head's due time (or one tick, so `stop` is seen promptly).
fn run_audio(line: Arc<AudioLine>, stop: Arc<AtomicBool>) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let now = line.clock.now_us();
        let mut q = line.queue.lock();
        match q.chunks.front().map(|c| c.due_us) {
            None => {
                line.ready.wait_for(&mut q, AUDIO_TICK);
            }
            Some(due) if due <= now => {
                let mut out: Vec<f32> = Vec::new();
                while let Some(c) = q.chunks.front() {
                    if c.due_us > now {
                        break;
                    }
                    let c = q.chunks.pop_front().expect("front exists");
                    q.samples -= c.samples.len();
                    out.extend_from_slice(&c.samples);
                }
                drop(q);
                if !out.is_empty() {
                    (line.sink)(&out);
                }
            }
            Some(due) => {
                let wait = Duration::from_micros(due - now).min(AUDIO_TICK);
                line.ready.wait_for(&mut q, wait);
            }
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
    /// The `Timeline` session this player belongs to, captured on its first picture. A decoder
    /// thread that outlives its session keeps its old value and stops contributing pictures
    /// (`Timeline::clear` bumps the session) instead of injecting stale frames into the next one.
    /// A player that never showed a picture before its session ended captures the new session on
    /// its first push: at most one picture, and only after a decoder was wedged across a reconnect.
    session: Option<u64>,
}

impl PlayOut {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            period: 1_000_000 / u64::from(fps.max(1)),
            last_due: None,
            session: None,
        }
    }

    pub(crate) fn push(
        &mut self,
        timeline: &Mutex<Timeline>,
        stats: &ReceiverStats,
        f: VideoFrame,
        received_us: u64,
    ) {
        let mut t = timeline.lock();
        match self.session {
            Some(s) if s != t.session => return,
            None => self.session = Some(t.session),
            _ => {}
        }
        let ready = t.now_us();
        let period = self.period;
        let due = match self.last_due {
            Some(prev) if prev + period >= ready && prev + period <= ready + 4 * period => {
                prev + period
            }
            _ => ready + period,
        };
        self.last_due = Some(due);
        // The hardware stream arrives as transport packets, not whole frames: the newest packet
        // time is the best local "received" stamp for a picture the decoder emits (see timing.rs).
        let received_us = if received_us == 0 { ready } else { received_us };
        t.push(
            due,
            Some(f),
            FrameStamp {
                received_us,
                decoded_us: ready,
                due_us: due,
                // The transport stream carries no per-frame sender stamp (the pacer's `due` is
                // local), so only the hand-off age can be measured on this path.
                sched_lat_us: 0,
                late: false,
                seq: 0,
            },
        );
        drop(t);
        stats.frames.fetch_add(1, Ordering::Relaxed);
        stats.record_received();
        stats.record_decode(received_us, ready);
    }
}

/// Feeds an FFmpeg decoder for byte-stream (hardware codec) links. FFmpeg
/// decodes on the GPU where it can and hands back NV12 (1.5 bytes per pixel
/// through the pipe instead of 4), which stays NV12 until something needs pixels (the GPU compositor converts it).
struct StreamDecoder {
    /// Shared so `StreamSink` can kill the child on teardown even while the writer thread is parked
    /// inside a pipe write (`stdin.write_all` is the one call that cannot be timed out).
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    /// The newest transport chunk's local receive time. FFmpeg's raw-video pipe gives no way to
    /// attribute an output picture to the chunk that produced it, so this is the closest local
    /// "received" stamp on the FFmpeg fallback path (see `timing.rs`).
    arrived: Arc<AtomicU64>,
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
        let child = Arc::new(Mutex::new(child));
        let arrived = Arc::new(AtomicU64::new(0));
        let dec_arrived = arrived.clone();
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
                    let received = dec_arrived.load(Ordering::Relaxed);
                    let nv12 = Arc::new(nv12);
                    pool.track_buffer(&nv12);
                    play.push(
                        &timeline,
                        &stats,
                        VideoFrame::from_nv12(w, h, nv12),
                        received,
                    );
                }
            })?;
        Ok(Self {
            child,
            stdin,
            arrived,
        })
    }

    /// Feeds a transport chunk and remembers when it reached the socket thread. Runs on the
    /// `link-stream-write` thread (see [`StreamSink`]), never on the session thread.
    fn write(&mut self, bytes: &[u8], arrived_us: u64) -> bool {
        self.arrived.store(arrived_us, Ordering::Relaxed);
        self.stdin.write_all(bytes).is_ok()
    }

    /// The child process handle, for a teardown that must unblock a parked `write_all`.
    fn child(&self) -> Arc<Mutex<Child>> {
        self.child.clone()
    }
}

impl Drop for StreamDecoder {
    fn drop(&mut self) {
        let mut child = self.child.lock();
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// How many transport chunks the decoder thread may run ahead of the writer. Each chunk is a
/// handful of MPEG-TS packets (tens of KB at most), so 16 is well under a frame of link data and
/// absorbs a burst from the network without becoming a second unbounded queue.
const STREAM_QUEUE: usize = 16;
/// The session thread's longest single wait when handing a chunk to the decoder thread.
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_millis(100);
/// How long the session will keep retrying one chunk while a decoder refuses to consume it before
/// it gives up and reconnects. Matches the existing "no picture for 5 s" watchdog: a wedged
/// decoder must not park the session (and with it `LinkReceiver::drop`) forever.
const STREAM_WRITE_GIVE_UP: Duration = Duration::from_secs(5);

/// Owns a hardware-stream decoder on its own thread.
///
/// `NativeDecoder::write_at` blocks in a bounded-channel `send` and `StreamDecoder::write` blocks in
/// `stdin.write_all`; both used to run on the session thread, and neither `shutdown()` nor a join
/// can unblock them, so a driver or FFmpeg stall could park `LinkReceiver::drop` forever
/// (link-reliability audit §3.3). Here the decoder lives on a `link-stream-write` thread and the
/// session only offers chunks through a small bounded queue with a timeout, checking `stop` between
/// attempts:
///
/// * worst case for one offer: [`STREAM_WRITE_TIMEOUT`] (100 ms);
/// * worst case before the session calls the decoder stalled and reconnects: [`STREAM_WRITE_GIVE_UP`]
///   (5 s), after which `session()` returns and `Timeline::clear()` runs;
/// * the decoder thread is **not joined** on teardown. It owns only the decoder (and, for FFmpeg,
///   the child, which `Drop` kills to unblock a parked pipe write), never the socket, the timeline
///   handle needed by the next session, or anything the caller waits on. A decoder wedged inside
///   one OS call therefore delays nothing; the thread ends when the call returns.
struct StreamSink {
    tx: crossbeam_channel::Sender<(Vec<u8>, u64)>,
    stop: Arc<AtomicBool>,
    /// A native decoder that gave up (for the FFmpeg handover), and why.
    failed: Arc<AtomicBool>,
    why: Arc<Mutex<String>>,
    /// The FFmpeg child, shared so teardown can kill it even if the writer thread is parked.
    child: Option<Arc<Mutex<Child>>>,
    native: bool,
}

impl StreamSink {
    fn native(
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
    ) -> anyhow::Result<Self> {
        let decoder = native::NativeDecoder::start(w, h, fps, timeline, stats)?;
        let (failed, why) = (decoder.failed.clone(), decoder.why.clone());
        let (tx, rx) = crossbeam_channel::bounded::<(Vec<u8>, u64)>(STREAM_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::Builder::new()
            .name("link-stream-write".into())
            .spawn(move || {
                for (bytes, arrived) in rx {
                    // Checked between writes: a normal teardown never waits for a decoder that is
                    // merely slow. A decoder wedged *inside* one write is the case the session's
                    // bounded offers and the detach in `Drop` cover.
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    if !decoder.write_at(&bytes, arrived) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx,
            stop,
            failed,
            why,
            child: None,
            native: true,
        })
    }

    fn ffmpeg(
        ffmpeg: &std::path::Path,
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
    ) -> anyhow::Result<Self> {
        let decoder = StreamDecoder::start(ffmpeg, w, h, fps, timeline, stats)?;
        let child = decoder.child();
        let (tx, rx) = crossbeam_channel::bounded::<(Vec<u8>, u64)>(STREAM_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::Builder::new()
            .name("link-stream-write".into())
            .spawn(move || {
                let mut decoder = decoder;
                for (bytes, arrived) in rx {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    if !decoder.write(&bytes, arrived) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx,
            stop,
            failed: Arc::new(AtomicBool::new(false)),
            why: Arc::new(Mutex::new(String::new())),
            child: Some(child),
            native: false,
        })
    }

    /// Offers one transport chunk to the decoder thread. `false` means the session should end (stop
    /// requested, decoder gone, or it has refused to consume for [`STREAM_WRITE_GIVE_UP`]).
    fn write(&self, bytes: &[u8], arrived_us: u64, stop: &AtomicBool) -> bool {
        let mut chunk = (bytes.to_vec(), arrived_us);
        let mut waited = Duration::ZERO;
        loop {
            if stop.load(Ordering::Relaxed) || self.stop.load(Ordering::Relaxed) {
                return false;
            }
            match self.tx.send_timeout(chunk, STREAM_WRITE_TIMEOUT) {
                Ok(()) => return true,
                Err(crossbeam_channel::SendTimeoutError::Timeout(c)) => {
                    chunk = c;
                    waited += STREAM_WRITE_TIMEOUT;
                    if waited >= STREAM_WRITE_GIVE_UP {
                        log::warn!(
                            "Ferrous Link: the hardware decoder stopped consuming for {} s; reconnecting",
                            waited.as_secs()
                        );
                        return false;
                    }
                }
                Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => return false,
            }
        }
    }
}

impl Drop for StreamSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // A `write_all` parked on a stalled FFmpeg pipe is released by killing the child: the read
        // end closes and the write fails. This is the one decoder I/O the session cannot interrupt,
        // so it happens here rather than in a join.
        if let Some(child) = &self.child {
            let mut c = child.lock();
            let _ = c.kill();
            let _ = c.wait();
        }
        // The writer thread is deliberately detached; see the type's comment.
    }
}

/// A frame (or repeat) on its way from the network to the timeline.
struct Decoded {
    seq: u64,
    /// Sender timestamp (µs, sender's clock) and local arrival (µs, receiver's monotonic clock).
    ts: u64,
    arrived: u64,
    /// When the decoder worker finished (µs, receiver's monotonic clock); 0 when timing is off.
    decoded_us: u64,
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
    /// The previous frame's sender timestamp, for the wall-clock step guard.
    last_ts: Option<u64>,
    /// Published after every frame so the audio delay line uses the same sender→local mapping.
    pace: Arc<PaceClock>,
}

const MAX_DELAY_US: i64 = 150_000;

/// Two consecutive frames whose sender timestamps differ by more than this are a wall-clock step
/// (NTP or a manual change, on either PC), not jitter or loss. One frame is 16.7 ms at 60 fps and
/// the pacer absorbs at most 150 ms of jitter, so 500 ms is unambiguous; smaller jumps are treated
/// as the jitter they look like.
const CLOCK_STEP_US: u64 = 500_000;

impl Pacer {
    fn new(fps: u32, pace: Arc<PaceClock>) -> Self {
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
            last_ts: None,
            pace,
        }
    }

    /// Local due time for a frame sent at `ts` that arrived at `arrived`
    /// and is ready (decoded) at `ready`; the flag is true when it was already late.
    fn due(&mut self, ts: u64, arrived: u64, ready: u64) -> (u64, bool) {
        if ts == 0 {
            // A message without a sender timestamp (a short/hostile REPEAT) has no slot in the
            // cadence: show it as soon as it is ready and leave the mapping (and the audio that
            // reads it) untouched. Without this, a zero would look like a -50-year clock step and
            // re-anchor the base on it.
            return (ready, false);
        }
        let transit = arrived as i64 - ts as i64;
        // A wall-clock step moves `transit` by the whole step, and the sliding minimum would keep
        // the poisoned value for the whole 2–4 s window: a forward step then holds every picture
        // until it rolls (the picture jumps ahead of real time), a backward step makes each frame
        // look late and shows it immediately. Re-anchor the mapping on this frame instead; the
        // quality window does the same for its own numbers (see `quality_clock_step`).
        // Bound: `CLOCK_STEP_US` (500 ms) in either direction.
        if self
            .last_ts
            .is_some_and(|prev| ts.abs_diff(prev) > CLOCK_STEP_US)
        {
            self.min_now = transit;
            self.min_prev = i64::MAX;
            self.window = Instant::now();
        }
        self.last_ts = Some(ts);
        self.min_now = self.min_now.min(transit);
        if self.window.elapsed() >= Duration::from_secs(2) {
            // Sliding minimum over 2–4 s, so clock drift is followed.
            self.min_prev = self.min_now;
            self.min_now = transit;
            self.window = Instant::now();
        }
        let base = self.min_now.min(self.min_prev);
        let delay = self.delay_us;
        let due = ts as i64 + base + delay;
        // Publish exactly the mapping this due time was built from: the audio delay line turns a
        // sender timestamp into the same local time, so audio and video shift together.
        self.pace.base_us.store(base, Ordering::Relaxed);
        self.pace.delay_us.store(delay, Ordering::Relaxed);
        self.frames += 1;
        let late = (ready as i64) > due;
        if late {
            self.late += 1;
        }
        if self.eval.elapsed() >= Duration::from_secs(1) {
            self.eval = Instant::now();
            if self.late * 100 > self.frames || self.late >= 3 {
                self.delay_us = (self.delay_us + self.period_us / 2).min(MAX_DELAY_US);
                self.clean_secs = 0;
            } else {
                self.clean_secs += 1;
                if self.clean_secs >= 5 && self.delay_us > self.period_us / 2 {
                    self.delay_us -= 1000;
                }
            }
            self.late = 0;
            self.frames = 0;
        }
        (due.max(ready as i64) as u64, late)
    }
}

/// Detects a *backward* sender clock step between consecutive frames: only a backward jump cannot
/// be a sender pause, so it is the one the quality window would otherwise count as a burst of
/// reorders (`quality.rs`). A forward jump above one second is already a new segment there. Bound:
/// `CLOCK_STEP_US` (500 ms); a smaller backward wobble is still reported as a reorder, by design.
/// A frame without a timestamp (zero) never updates the reference.
fn quality_clock_step(last: &mut Option<u64>, ts: u64) -> bool {
    if ts == 0 {
        return false;
    }
    let stepped = last.is_some_and(|prev| prev > ts && prev - ts > CLOCK_STEP_US);
    *last = Some(ts);
    stepped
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

/// A PAKE failure at pairing time. It means the two sides derived different keys — almost always a
/// PIN typed differently on the two PCs, occasionally a `Hello` altered in flight (its bytes are the
/// PAKE associated data) — and the fix is the same either way, so the message gives that action and
/// keeps the crate's detail in brackets. This replaces the old `"wrong PIN for …"` branch in the
/// message loop, which was unreachable: an encrypted link fails here, before any record is opened,
/// and an open link's `Cipher::open` never fails. Users therefore saw only
/// `pairing confirmation failed: …`, with no word about the PIN they had just mistyped.
fn pair_failed(name: &str, e: anyhow::Error) -> anyhow::Error {
    anyhow::anyhow!(
        "\"{name}\" and this PC could not pair: the PIN does not match on both PCs (or the link was \
         changed in transit). Type the same PIN on both, in Settings → Ferrous Link. [{e}]"
    )
}

/// Saturating `Duration` → whole milliseconds, for the latched connect/reconnect fields.
fn millis_u32(d: Duration) -> u32 {
    d.as_millis().min(u128::from(u32::MAX)) as u32
}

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
    attempt_start: Instant,
    reconnect_from: Option<Instant>,
) -> anyhow::Result<()> {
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
        // SPAKE2: the receiver is party B. The Hello bytes are the associated data. Both failures
        // below are a pairing-code mismatch (see `pair_failed`), so they are reported in the user's
        // terms rather than as SPAKE2 detail.
        let pa = protocol::read_raw_limited(&mut reader, protocol::MAX_HANDSHAKE)?;
        let (pb, state) = crate::pake::start_receiver(pin, &hello_bytes)?;
        protocol::write_raw(&mut stream, &pb)?;
        let out =
            crate::pake::finish_receiver(state, &pa).map_err(|e| pair_failed(&hello.name, e))?;
        let peer = protocol::read_raw_limited(&mut reader, protocol::MAX_HANDSHAKE)?;
        out.verify_peer(&peer)
            .map_err(|e| pair_failed(&hello.name, e))?;
        protocol::write_raw(&mut stream, &out.confirmation)?;
        let (k_s2r, k_r2s) = protocol::record_keys(&out.session_key);
        (
            Cipher::new(Some(k_s2r), 1),
            Arc::new(Mutex::new(Cipher::new(Some(k_r2s), 2))),
        )
    };
    // Bounded reads are what make a silent peer detectable: the session read below retries short
    // timeouts (partial framing is preserved) and gives up after SESSION_SILENCE, so a Wi-Fi drop or a
    // sleeping PC becomes a reconnect instead of a frozen picture that still reports "connected".
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(None)?;
    *stats.sender_name.lock() = hello.name.clone();
    *stats.codec.lock() = format!("{:?}", hello.codec);
    *stats.error.lock() = None;
    // A (re)connect is a new stream: the quality window's timestamps and gaps do not carry over.
    stats.begin_quality(hello.fps);
    // The sender→local clock mapping the presenter fills in every frame; the audio delay line reads
    // it so a chunk is played against the picture, not on arrival (A/V sync).
    let pace = Arc::new(PaceClock::default());

    // Pinger: one round trip per second for RTT and clock offset (µs). [`NO_OFFSET`] until the first
    // PONG: the two PCs' wall clocks are unrelated, so a picture processed before it has no usable
    // sender→local mapping (the scheduled-latency estimate would be off by the clock difference).
    let offset = Arc::new(Mutex::new(NO_OFFSET));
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
        CodecKind::Jpeg => thread::available_parallelism()
            .map_or(4, |n| n.get() / 2)
            .clamp(2, 8),
        _ => 1,
    };
    let (job_tx, job_rx) = crossbeam_channel::bounded::<(u64, u64, Vec<u8>)>(workers * 2);
    let (done_tx, done_rx) = crossbeam_channel::unbounded::<Decoded>();
    // All receive-path stamps use the timeline's monotonic clock (never the sender's wall clock).
    let clock = timeline.lock().clock;
    // Audio runs on the same clock as the picture: PCM chunks wait here until the pacer's due time
    // for the timestamp they carry. `None` when this receiver was started without an audio sink.
    // Dropped with the session, so queued audio from a dead link never plays into the next.
    let audio_delay = audio.as_ref().map(|sink| {
        AudioDelay::start(
            sink.clone(),
            clock,
            hello.fps,
            pace.clone(),
            Arc::new(AtomicBool::new(false)),
            stats.clone(),
        )
    });
    let mut decoders = Vec::new();
    if hello.codec != CodecKind::Stream {
        for i in 0..workers {
            let (job_rx, done_tx, codec_kind, stats, clock) = (
                job_rx.clone(),
                done_tx.clone(),
                hello.codec,
                stats.clone(),
                clock,
            );
            decoders.push(
                thread::Builder::new()
                    .name(format!("link-decode-{i}"))
                    .spawn(move || {
                        let mut jpeg = codec::JpegDecoder::new().ok();
                        let mut lossless = LosslessDecoder::default();
                        for (seq, arrived, body) in job_rx {
                            let parsed = codec::parse_header(&body);
                            let frame = parsed.and_then(|(_, w, h, data)| match codec_kind {
                                CodecKind::Jpeg => jpeg.as_mut()?.decode(data, w, h),
                                CodecKind::Lossless => lossless.decode(data, w, h),
                                CodecKind::Stream => None,
                            });
                            // Stamp decode completion here, not in the presenter: the presenter's
                            // wait for an earlier sequence number is not decode time.
                            let decoded_us = if stats.timing_enabled() {
                                clock.now_us()
                            } else {
                                arrived
                            };
                            let ts = parsed.map_or(0, |p| p.0);
                            if done_tx
                                .send(Decoded {
                                    seq,
                                    ts,
                                    arrived,
                                    decoded_us,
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
    let presenter = {
        let (timeline, stats, offset, fps, pace) = (
            timeline.clone(),
            stats.clone(),
            offset.clone(),
            hello.fps,
            pace.clone(),
        );
        thread::Builder::new()
            .name("link-present".into())
            .spawn(move || {
                let mut pacer = Pacer::new(fps, pace);
                let mut pending = std::collections::BTreeMap::new();
                let mut next = 0u64;
                for d in done_rx {
                    pending.insert(d.seq, d);
                    while let Some(d) = pending.remove(&next) {
                        next += 1;
                        if d.frame.is_none() && !d.repeat {
                            stats.decode_errors.fetch_add(1, Ordering::Relaxed);
                            stats.record_dropped();
                            continue;
                        }
                        if d.frame.is_some() {
                            stats.record_decode(d.arrived, d.decoded_us);
                        }
                        let mut t = timeline.lock();
                        let ready = t.now_us();
                        let (due, late) = pacer.due(d.ts, d.arrived, ready);
                        // A repeat only means something once a picture is showing.
                        if d.repeat && t.current.is_none() && t.queue.is_empty() {
                            continue;
                        }
                        // Capture to on-screen: network + decode + jitter delay. The consumer takes
                        // the picture on its next tick, so this is the *scheduled* latency; the real
                        // hand-off is stamped by `record_displayed` (see `handoff_latency`).
                        let shown_wall = protocol::now_us() as i64 + (due as i64 - ready as i64);
                        let off = *offset.lock();
                        // Before the first PONG there is no sender→local clock mapping: keep the old
                        // `latency_ms` behaviour (offset 0) but do not put a clock-difference-sized
                        // sample into the hand-off window, which would poison its max.
                        let known_clock = off != NO_OFFSET;
                        let lat = shown_wall + (if known_clock { off } else { 0 }) - d.ts as i64;
                        let lat_us = lat.max(0) as u64;
                        let sched_lat_us = if d.ts == 0 || !known_clock { 0 } else { lat_us };
                        stats.latency_ms.store(
                            (lat_us / 1000).min(u64::from(u32::MAX)) as u32,
                            Ordering::Relaxed,
                        );
                        let stamp = FrameStamp {
                            received_us: d.arrived,
                            decoded_us: d.decoded_us,
                            due_us: due,
                            sched_lat_us,
                            late,
                            seq: 0,
                        };
                        t.push(due, d.frame, stamp);
                        drop(t);
                        stats.frames.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })?
    };
    let mut seq = 0u64;
    let mut stream_sink: Option<StreamSink> = None;
    // In-process decoding is tried first; FERROUS_LINK_FFMPEG=1 (or any failure) keeps FFmpeg doing it.
    let mut native_ok = std::env::var_os("FERROUS_LINK_FFMPEG").is_none();
    let mut bytes_window = (Instant::now(), 0u64, stats.frames.load(Ordering::Relaxed));
    // Same opt-in as the engine and outputs: FERROUS_PERF_LOG=1 logs the receive-path summary.
    let perf_log = std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
    let mut last_perf = Instant::now();
    // Any message from the peer proves it is alive; the sender answers a 1 Hz PING even when the
    // picture is static, so three missed seconds means it is gone.
    let mut last_rx = Instant::now();
    let mut first = true;
    // Last sender frame timestamp seen, for the wall-clock step guard (`quality_clock_step`).
    let mut last_video_ts: Option<u64> = None;
    // Hardware stream: bytes arriving but no picture coming out means the
    // decoder never found the stream's parameters; reconnecting joins afresh.
    let mut stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let session_silence = Duration::from_secs(3);
        let raw = match protocol::read_raw_interruptible(
            &mut reader,
            protocol::MAX_MESSAGE,
            stop,
            Some(last_rx + session_silence),
        ) {
            Ok(r) => {
                last_rx = Instant::now();
                r
            }
            Err(e) => {
                stats.error.lock().replace(format!("link lost: {e}"));
                break Err(e);
            }
        };
        // Whole message read off the socket: the per-frame receive stamp.
        let arrived = clock.now_us();
        bytes_window.1 += raw.len() as u64 + 4;
        // A failure here is a corrupted record, not a PIN problem: a wrong PIN (or a rewritten
        // Hello) fails in the PAKE above, before the record layer, and an open link's cipher never
        // fails. This used to claim `wrong PIN` on the first message, which was unreachable.
        let body = match rx.open(raw) {
            Ok(b) => b,
            // Break (not `?`) so the teardown below still clears the timeline: the last picture
            // must not outlive the connection.
            Err(e) => break Err(e),
        };
        if first {
            first = false;
            stats.connected.store(true, Ordering::Relaxed);
            stats.record_connected(Instant::now(), attempt_start, reconnect_from);
        }
        // A zero-length message is legal framing: it must not index past the end.
        let Some((&k, p)) = body.split_first() else {
            continue;
        };
        match k {
            kind::VIDEO => {
                stats.record_received();
                // The payload starts with the sender's dispatch stamp: that is the frame's slot in
                // the sender's cadence, used for jitter/loss/reorder (see quality.rs).
                if let Some((ts, _, _, _)) = codec::parse_header(p) {
                    if quality_clock_step(&mut last_video_ts, ts) {
                        // A clock step backwards is a new sender→local mapping, not a burst of
                        // reordered frames: restart the quality window instead of counting it.
                        log::info!(
                            "Ferrous Link: the sender's clock stepped back; restarting the quality window"
                        );
                        stats.reset_quality();
                    }
                    stats.record_arrival(ts, arrived);
                }
                // C5: nothing has asked for a picture for a second (an un-drawn Link source).
                // Release the ring and skip the decode. A JPEG is independent, so the next frame
                // resumes normally. Lossless deltas and the hardware stream must keep decoding (a
                // missed delta breaks the chain and the receiver cannot request a keyframe from
                // here); for those only the ring is capped, by `trim_idle`/`push`.
                if hello.codec == CodecKind::Jpeg && timeline.lock().trim_idle() {
                    stats.record_idle_skip();
                    continue;
                }
                let job = (seq, arrived, p.to_vec());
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
                            stats.record_dropped();
                        }
                        Err(_) => break Err(anyhow::anyhow!("decoder stopped")),
                    }
                }
            }
            kind::REPEAT if p.len() >= 8 => {
                // Same picture as before, at this frame's time. It still occupies a frame slot.
                let ts = u64::from_be_bytes(p[0..8].try_into().unwrap());
                if quality_clock_step(&mut last_video_ts, ts) {
                    log::info!(
                        "Ferrous Link: the sender's clock stepped back; restarting the quality window"
                    );
                    stats.reset_quality();
                }
                stats.record_arrival(ts, arrived);
                // C5: a static scene sends only repeats, so release the ring here too when nobody
                // is drawing the source (the animated path does it on each `VIDEO`).
                let _ = timeline.lock().trim_idle();
                if done_tx
                    .send(Decoded {
                        seq,
                        ts,
                        arrived,
                        decoded_us: arrived,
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
                if stream_sink.is_none() {
                    stream_sink = if native_ok {
                        match StreamSink::native(
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                        ) {
                            Ok(sink) => {
                                log::info!(
                                    "Ferrous Link: decoding the hardware stream inside Ferrous"
                                );
                                stream_watch =
                                    (Instant::now(), stats.frames.load(Ordering::Relaxed));
                                Some(sink)
                            }
                            Err(e) => {
                                log::info!("Ferrous Link: in-process decoding unavailable ({e:#}); using FFmpeg");
                                native_ok = false;
                                match StreamSink::ffmpeg(
                                    ffmpeg,
                                    hello.width,
                                    hello.height,
                                    hello.fps,
                                    timeline.clone(),
                                    stats.clone(),
                                ) {
                                    Ok(sink) => Some(sink),
                                    // Break so the teardown still clears the timeline.
                                    Err(e) => break Err(e),
                                }
                            }
                        }
                    } else {
                        match StreamSink::ffmpeg(
                            ffmpeg,
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                        ) {
                            Ok(sink) => Some(sink),
                            Err(e) => break Err(e),
                        }
                    };
                }
                // The in-process decoder gave up, or showed nothing for a few seconds: hand over to FFmpeg
                // (which starts showing at the next keyframe, at most a second away).
                let give_up = match &stream_sink {
                    Some(sink) if sink.native => {
                        if sink.failed.load(Ordering::Relaxed) {
                            log::warn!("Ferrous Link: in-process decoder stopped ({}); switching to FFmpeg", sink.why.lock());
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
                    match StreamSink::ffmpeg(
                        ffmpeg,
                        hello.width,
                        hello.height,
                        hello.fps,
                        timeline.clone(),
                        stats.clone(),
                    ) {
                        Ok(sink) => stream_sink = Some(sink),
                        Err(e) => break Err(e),
                    }
                    stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
                }
                // Bounded offer: the session thread never waits on a decoder channel or pipe for
                // longer than `STREAM_WRITE_TIMEOUT` at a time, so `stop` is always seen (audit #4).
                let wrote = stream_sink
                    .as_ref()
                    .is_some_and(|sink| sink.write(&p[8..], arrived, stop));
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
                // Held until its due time on the pacer's clock, so it lines up with the picture
                // instead of playing `delay_us` (1–9 frames) ahead of it.
                if let Some(delay) = &audio_delay {
                    delay.push(p, arrived);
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
        if perf_log && last_perf.elapsed() >= Duration::from_secs(5) {
            last_perf = Instant::now();
            stats.log_perf(&hello.name);
        }
    };
    if perf_log {
        stats.log_perf(&hello.name);
    }
    alive.store(false, Ordering::Relaxed);
    let _ = stream.shutdown(Shutdown::Both);
    drop((job_tx, done_tx));
    for d in decoders {
        let _ = d.join();
    }
    let _ = presenter.join();
    // Stop the audio clock with the session: queued audio from a dead link must not play into the
    // next one. Worst case is one `AUDIO_TICK` (20 ms) plus the sink call.
    drop(audio_delay);
    timeline.lock().clear();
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
mod receive_timing_tests {
    use super::*;
    use crate::timing::FrameStamp;

    fn frame() -> VideoFrame {
        VideoFrame::new(2, 2, vec![17u8; 2 * 2 * 4])
    }

    #[test]
    fn a_disconnected_link_does_not_keep_the_last_picture() {
        let mut timeline = Timeline::new();
        let stamp = FrameStamp {
            received_us: 0,
            decoded_us: 0,
            due_us: 0,
            sched_lat_us: 0,
            late: false,
            seq: 0,
        };
        timeline.push(0, Some(frame()), stamp);
        assert!(
            timeline.take_due(false).is_some(),
            "a due picture is handed out"
        );
        timeline.clear();
        assert!(
            timeline.take_due(false).is_none(),
            "the last picture must not outlive the connection"
        );
    }
    #[test]
    fn a_duplicate_acquire_counts_a_stale_poll() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        let base = timeline.now_us();
        let stamp = FrameStamp {
            received_us: base,
            decoded_us: base,
            due_us: 0,
            sched_lat_us: 0,
            late: false,
            seq: 0,
        };
        timeline.push(0, Some(frame()), stamp);
        assert!(timeline.take_due(false).is_some(), "first poll: picture");
        assert_eq!(
            stats.stale_frame_polls.load(Ordering::Relaxed),
            0,
            "a picture handed out for the first time is not a stale poll"
        );
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 1);

        // No new picture came due: the same serial is handed out again.
        assert!(
            timeline.take_due(false).is_some(),
            "repeat poll: same picture"
        );
        assert_eq!(
            stats.stale_frame_polls.load(Ordering::Relaxed),
            1,
            "the duplicate serial is a stale poll"
        );
        assert_eq!(
            stats.frames_displayed.load(Ordering::Relaxed),
            1,
            "a duplicate is not a second displayed picture"
        );

        // A new picture has a new serial: the counter stops moving.
        timeline.push(0, Some(frame()), stamp);
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.stale_frame_polls.load(Ordering::Relaxed), 1);
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn decode_and_display_samples_aggregate_without_allocating_per_frame() {
        let stats = ReceiverStats::default();
        for i in 0..100u64 {
            stats.record_decode(i * 10_000, i * 10_000 + 400);
        }
        assert_eq!(stats.frames_decoded.load(Ordering::Relaxed), 100);
        let (p50, p95) = stats.recv_to_decode_percentiles().unwrap();
        assert_eq!((p50, p95), (400, 400));

        for i in 0..100u64 {
            let stamp = FrameStamp {
                received_us: i * 10_000,
                decoded_us: i * 10_000 + 400,
                due_us: i * 10_000 + 30_000,
                sched_lat_us: 0,
                late: false,
                seq: i,
            };
            stats.record_displayed(&stamp, i * 10_000 + 20_000);
        }
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 100);
        let (p50, p95) = stats.recv_to_display_percentiles().unwrap();
        assert_eq!((p50, p95), (20_000, 20_000));
        let (p50, p95) = stats.decode_to_display_percentiles().unwrap();
        assert_eq!((p50, p95), (19_600, 19_600));
        let line = stats.stats_line();
        assert!(line.contains("frames recv 0 dec 100 disp 100"), "{line}");
        assert!(line.contains("recv->display p50 20.00 ms"), "{line}");
    }

    /// C3: the enforced latency used to be the pacer's *scheduled* number, sampled once a second.
    /// The hand-off window measures every picture: scheduled latency + how late the consumer was.
    #[test]
    fn handoff_latency_is_scheduled_plus_the_consumers_lateness() {
        let stats = ReceiverStats::default();
        // Scheduled 25 ms; the consumer took the picture 8 ms after its due time (one tick at 60 Hz).
        let stamp = FrameStamp {
            received_us: 10_000,
            decoded_us: 12_000,
            due_us: 40_000,
            sched_lat_us: 25_000,
            late: false,
            seq: 1,
        };
        stats.record_displayed(&stamp, 48_000);
        let handoff = stats.handoff_latency().expect("one hand-off sample");
        assert_eq!(
            (
                handoff.p50_us,
                handoff.p95_us,
                handoff.max_us,
                handoff.samples
            ),
            (33_000, 33_000, 33_000, 1),
            "25 ms scheduled + 8 ms late"
        );
        let age = stats.handoff_age().expect("one age sample");
        assert_eq!((age.p50_us, age.max_us), (8_000, 8_000));
        assert!(
            stats.stats_line().contains("handoff p50 33.00 ms"),
            "{}",
            stats.stats_line()
        );

        // A message with no sender timestamp (the stream path) leaves the scheduled part at 0: the
        // window must report the age, not a wall-clock difference.
        let stream = FrameStamp {
            received_us: 50_000,
            decoded_us: 51_000,
            due_us: 60_000,
            sched_lat_us: 0,
            late: false,
            seq: 2,
        };
        stats.record_displayed(&stream, 63_000);
        let handoff = stats.handoff_latency().unwrap();
        assert_eq!(handoff.max_us, 33_000, "the worse of the two samples");
        assert_eq!(handoff.samples, 2);
        assert_eq!(stats.handoff_age().unwrap().max_us, 8_000);
    }

    /// C5: a source nobody draws holds one picture instead of 32, and the first poll after the
    /// source is drawn again gets that picture (no permanent gap).
    #[test]
    fn an_un_drawn_source_releases_the_ring_and_resumes_on_the_next_poll() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        let base = timeline.now_us();
        let push = |timeline: &mut Timeline, due: u64| {
            timeline.push(
                due,
                Some(frame()),
                FrameStamp {
                    received_us: base,
                    decoded_us: base,
                    due_us: due,
                    sched_lat_us: 0,
                    late: false,
                    seq: 0,
                },
            )
        };
        // No `take_due` yet: nobody draws the source. Forty pictures arrive.
        for i in 0..40u64 {
            push(&mut timeline, base + i * 16_666);
        }
        let retained = timeline.queue.len() + if timeline.current.is_some() { 1 } else { 0 };
        assert!(
            retained <= 2,
            "an un-drawn source retained {retained} pictures"
        );
        assert!(
            stats.frames_dropped.load(Ordering::Relaxed) == 39,
            "39 of the 40 un-drawn pictures are counted as dropped: {}",
            stats.frames_dropped.load(Ordering::Relaxed)
        );

        // The first poll resumes the source and shows the kept picture immediately.
        assert!(
            timeline.take_due(false).is_some(),
            "a resumed source has a picture for its first poll"
        );
        assert!(!timeline.idle(timeline.now_us()));

        // While drawn, pictures queue normally again (no drops at five waiting frames).
        let dropped_before = stats.frames_dropped.load(Ordering::Relaxed);
        let queued_before = timeline.queue.len();
        for i in 0..5u64 {
            push(&mut timeline, base + 1_000_000 + i * 16_666);
        }
        assert_eq!(
            timeline.queue.len(),
            queued_before + 5,
            "a drawn source queues pictures instead of shedding them"
        );
        assert_eq!(
            stats.frames_dropped.load(Ordering::Relaxed),
            dropped_before,
            "nothing is dropped while the source is drawn and the ring is under its cap"
        );
        assert!(!timeline.trim_idle(), "a drawn source is not trimmed");

        // The consumer stops again: the ring is released, one picture is kept, and a poll after
        // that still gets a picture (the source never goes permanently black).
        timeline.last_take_us = None;
        assert!(timeline.trim_idle(), "the stale source is trimmed");
        assert!(timeline.queue.is_empty(), "the waiting ring is released");
        assert!(
            timeline.current.is_some(),
            "one picture is kept for the resume poll"
        );
        // What the receive loop does for a JPEG while idle (C5): no decode, and the skip is counted
        // once in `frames_dropped` and attributed in `frames_idle_skipped`.
        let dropped_before_skip = stats.frames_dropped.load(Ordering::Relaxed);
        stats.record_idle_skip();
        assert_eq!(stats.frames_idle_skipped.load(Ordering::Relaxed), 1);
        assert_eq!(
            stats.frames_dropped.load(Ordering::Relaxed),
            dropped_before_skip + 1
        );
        assert!(timeline.take_due(false).is_some());
    }

    #[test]
    fn timeline_counts_new_pictures_dropped_and_late() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        // A consumer exists (the source is drawn): without this first poll the timeline is idle
        // from the start and would cap the ring at one picture (C5).
        assert!(timeline.take_due(false).is_none());
        let base = timeline.now_us();
        std::thread::sleep(Duration::from_millis(2));
        // Three pictures are due in one tick: the consumer only ever gets the newest.
        for i in 0..3u64 {
            timeline.push(
                base,
                Some(frame()),
                FrameStamp {
                    received_us: base.saturating_sub(1_000 + i),
                    decoded_us: base.saturating_sub(500),
                    due_us: base,
                    sched_lat_us: 0,
                    late: i == 2,
                    seq: 0,
                },
            );
        }
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 1);
        assert_eq!(stats.frames_dropped.load(Ordering::Relaxed), 2);
        assert_eq!(stats.frames_late.load(Ordering::Relaxed), 1);
        assert!(stats.last_frame_displayed_us.load(Ordering::Relaxed) > 0);
        assert_eq!(
            stats.last_frame_received_us.load(Ordering::Relaxed),
            base.saturating_sub(1_002)
        );
        // Asking again for the same picture is not a second display.
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn timing_can_be_disabled_for_zero_cost() {
        let stats = Arc::new(ReceiverStats::default());
        stats.set_timing_enabled(false);
        stats.record_received();
        stats.record_arrival(10_000, 10_500);
        stats.record_decode(10, 20);
        stats.record_dropped();
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        timeline.push(
            0,
            Some(frame()),
            FrameStamp {
                received_us: 1,
                decoded_us: 2,
                due_us: 0,
                sched_lat_us: 0,
                late: true,
                seq: 0,
            },
        );
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.frames_received.load(Ordering::Relaxed), 0);
        assert_eq!(stats.frames_decoded.load(Ordering::Relaxed), 0);
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 0);
        assert_eq!(stats.frames_dropped.load(Ordering::Relaxed), 0);
        assert_eq!(stats.frames_late.load(Ordering::Relaxed), 0);
        assert_eq!(stats.last_frame_displayed_us.load(Ordering::Relaxed), 0);
        assert!(stats.recv_to_decode_percentiles().is_none());
        assert!(stats.recv_to_display_percentiles().is_none());
        assert_eq!(stats.quality_snapshot(), LinkQuality::default());
    }

    #[test]
    fn quality_reports_missing_slots_and_late_pictures() {
        let stats = Arc::new(ReceiverStats::default());
        stats.begin_quality(100);
        // Ten 10 ms slots, one of which never arrives. (Sender timestamps are wall-clock µs; zero
        // is reserved for a message without a header, so start at an arbitrary positive time.)
        let base = 1_000_000u64;
        for i in 0..10u64 {
            if i == 5 {
                continue;
            }
            stats.record_arrival(base + i * 10_000, base + i * 10_000 + 500);
        }
        // Nine pictures handed over; the first two were already late when decoded.
        for i in 0..9u64 {
            stats.record_decode(base + i * 10_000, base + i * 10_000 + 400);
            let stamp = FrameStamp {
                received_us: base + i * 10_000,
                decoded_us: base + i * 10_000 + 400,
                due_us: base + i * 10_000 + 9_000,
                sched_lat_us: 0,
                late: i < 2,
                seq: i,
            };
            stats.record_displayed(&stamp, base + i * 10_000 + 8_000);
        }
        let q = stats.quality_snapshot();
        assert_eq!(q.samples, 9, "{q:?}");
        assert_eq!(q.loss_permille, 100, "{q:?}");
        assert_eq!(q.reordered, 0, "{q:?}");
        assert_eq!(q.late_permille, 222, "{q:?}");
        assert_eq!((q.displayed, q.decodes), (9, 9), "{q:?}");
        assert!(q.decode_p99_ms > 0.0, "{q:?}");

        // The existing latency API keeps reporting independently.
        assert_eq!(stats.recv_to_display_percentiles(), Some((8_000, 8_000)));
        assert!(
            stats.stats_line().contains("loss 100‰"),
            "{}",
            stats.stats_line()
        );

        // A reset empties the quality window only.
        stats.reset_quality();
        assert_eq!(stats.quality_snapshot(), LinkQuality::default());
        assert!(stats.recv_to_display_percentiles().is_some());
    }

    #[test]
    fn an_nv12_consumer_does_not_count_a_bgra_picture_as_displayed() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        timeline.push(
            0,
            Some(frame()),
            FrameStamp {
                received_us: 1,
                decoded_us: 2,
                due_us: 0,
                sched_lat_us: 0,
                late: false,
                seq: 0,
            },
        );
        assert!(timeline.take_due(true).is_none(), "JPEG/BGRA is not NV12");
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 0);
        // The same picture is still available to a consumer that can take BGRA.
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.frames_displayed.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn pacer_reports_late_frames() {
        let mut pacer = Pacer::new(60, Arc::new(PaceClock::default()));
        // Ready well after the sender timestamp + jitter delay: the due time is clamped to
        // "now" and the frame is flagged late for the counter.
        let (due, late) = pacer.due(1_000_000, 1_000_000, 5_000_000);
        assert!(late);
        assert_eq!(due, 5_000_000);
    }

    #[test]
    fn a_wall_clock_step_reanchors_the_pacer_instead_of_late_frames() {
        let mut pacer = Pacer::new(60, Arc::new(PaceClock::default()));
        let mut ts = 3_000_000u64;
        let arrived = 5_000_000u64;
        for i in 0..10u64 {
            let (due, late) =
                pacer.due(ts + i * 16_666, arrived + i * 16_666, arrived + i * 16_666);
            assert!(!late, "healthy frame {i} reported late");
            assert!(due >= arrived + i * 16_666, "frame {i} due {due}");
        }
        // The sender's wall clock steps 2 s backwards. Without the re-anchor the transit estimate
        // grows by 2 s and the mapping stays wrong for the 2–4 s window.
        ts -= 2_000_000;
        let after = arrived + 200_000;
        let (due, late) = pacer.due(ts + 10 * 16_666, after, after + 2_000);
        assert!(
            !late,
            "the first frame after a step must not be reported late"
        );
        assert!(
            (due as i64 - after as i64).abs() <= 20_000,
            "due {due} should be about one frame after arrival {after}"
        );
        // The published mapping follows the re-anchor, so audio lines up with the new clock too.
        let pace = pacer.pace.clone();
        assert_eq!(
            pace.base_us.load(Ordering::Relaxed),
            (after as i64) - (ts as i64 + 10 * 16_666)
        );
    }

    #[test]
    fn a_frame_without_a_timestamp_does_not_move_the_mapping() {
        let pace = Arc::new(PaceClock::default());
        let mut pacer = Pacer::new(60, pace.clone());
        pacer.due(1_000_000, 5_000_000, 5_000_000);
        let base = pace.base_us.load(Ordering::Relaxed);
        let (due, late) = pacer.due(0, 6_000_000, 6_000_000);
        assert!(!late, "an untimed frame is not late");
        assert_eq!(due, 6_000_000, "an untimed frame is shown when it is ready");
        assert_eq!(
            pace.base_us.load(Ordering::Relaxed),
            base,
            "an untimed frame must not re-anchor the mapping"
        );
    }

    #[test]
    fn a_backward_clock_step_restarts_quality_instead_of_counting_reorders() {
        let mut last = None;
        assert!(!quality_clock_step(&mut last, 1_000_000));
        assert!(!quality_clock_step(&mut last, 1_016_666));
        // 516 ms back: a step, not a reorder.
        assert!(quality_clock_step(&mut last, 500_000));
        // A small backward wobble is still a reorder, by design (the bound is 500 ms).
        assert!(!quality_clock_step(&mut last, 495_000));
        // A forward jump is a pause/loss, which quality.rs already handles as a new segment.
        assert!(!quality_clock_step(&mut last, 2_000_000));
        // A message without a timestamp never moves the reference.
        assert!(!quality_clock_step(&mut last, 0));
        assert_eq!(last, Some(2_000_000));
    }

    #[test]
    fn a_decoder_from_a_finished_session_cannot_repaint_the_timeline() {
        let timeline = Arc::new(Mutex::new(Timeline::new()));
        let stats = ReceiverStats::default();
        let mut play = PlayOut::new(60);
        play.push(&timeline, &stats, frame(), 0);
        // A player schedules one period ahead, so the picture is not due yet; what the push proves is
        // that it was accepted (PlayOut only counts a picture after the session check).
        assert_eq!(
            stats.frames.load(Ordering::Relaxed),
            1,
            "the first push belongs to the session and is accepted"
        );
        // The session ends (what `session()` does); a decoder thread that outlived it pushes again.
        timeline.lock().clear();
        play.push(&timeline, &stats, frame(), 0);
        assert_eq!(
            stats.frames.load(Ordering::Relaxed),
            1,
            "a picture from a finished session must not repaint the timeline"
        );
        assert!(timeline.lock().take_due(false).is_none());
    }
}

#[cfg(test)]
mod audio_delay_tests {
    use super::*;

    fn audio_payload(ts: u64, samples: usize, value: f32) -> Vec<u8> {
        let mut v = ts.to_be_bytes().to_vec();
        let q = (value * 32767.0) as i16;
        for _ in 0..samples {
            v.extend_from_slice(&q.to_le_bytes());
        }
        v
    }

    #[test]
    fn audio_waits_for_the_picture_then_plays() {
        let heard: Arc<Mutex<Vec<f32>>> = Arc::default();
        let h = heard.clone();
        let sink: AudioSink = Arc::new(move |s: &[f32]| h.lock().extend_from_slice(s));
        let clock = Clock::new();
        let pace = Arc::new(PaceClock::default());
        // The mapping the presenter publishes in the no-transit case: sender ts + 300 ms (inside
        // the 400 ms bound, so the chunk is schedulable).
        pace.base_us.store(0, Ordering::Relaxed);
        pace.delay_us.store(300_000, Ordering::Relaxed);
        let delay = AudioDelay::start(
            sink,
            clock,
            60,
            pace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(ReceiverStats::default()),
        );
        let now = clock.now_us();
        delay.push(&audio_payload(now, 960, 0.5), now);
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            heard.lock().is_empty(),
            "audio played before the picture's due time"
        );
        std::thread::sleep(Duration::from_millis(300));
        let a = heard.lock();
        assert_eq!(a.len(), 960, "the whole chunk is played once, not dropped");
        assert!((a[0] - 0.5).abs() < 0.001, "samples are unchanged");
    }

    #[test]
    fn the_audio_queue_drops_the_oldest_chunks_when_the_sink_stalls() {
        let open = Arc::new(AtomicBool::new(false));
        let sink_open = open.clone();
        let sink: AudioSink = Arc::new(move |_: &[f32]| {
            // A stalled mixer: hold the release thread here while the test fills the queue.
            while !sink_open.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let clock = Clock::new();
        let pace = Arc::new(PaceClock::default());
        pace.base_us.store(0, Ordering::Relaxed);
        pace.delay_us.store(0, Ordering::Relaxed);
        let stats = Arc::new(ReceiverStats::default());
        let delay = AudioDelay::start(
            sink,
            clock,
            60,
            pace,
            Arc::new(AtomicBool::new(false)),
            stats.clone(),
        );
        let now = clock.now_us();
        // Let the release thread take, and park on, the first chunk.
        delay.push(&audio_payload(now, 960, 0.25), now);
        std::thread::sleep(Duration::from_millis(60));
        // More audio than the cap holds, with nothing draining.
        for _ in 0..(AUDIO_QUEUE_MAX_SAMPLES / 960 + 40) {
            delay.push(&audio_payload(now, 960, 0.25), now);
        }
        let queued = delay.line.queue.lock();
        assert!(
            queued.samples <= AUDIO_QUEUE_MAX_SAMPLES,
            "queued {} samples",
            queued.samples
        );
        drop(queued);
        assert!(
            stats.audio_chunks_dropped.load(Ordering::Relaxed) > 0,
            "the cap must drop the oldest whole chunks, visible in ReceiverStats (C9)"
        );
        // Let the release thread finish, so dropping the delay joins promptly.
        open.store(true, Ordering::Relaxed);
    }

    #[test]
    fn an_unschedulable_audio_timestamp_is_dropped_not_queued() {
        let heard: Arc<Mutex<Vec<f32>>> = Arc::default();
        let h = heard.clone();
        let sink: AudioSink = Arc::new(move |s: &[f32]| h.lock().extend_from_slice(s));
        let clock = Clock::new();
        let pace = Arc::new(PaceClock::default());
        pace.base_us.store(0, Ordering::Relaxed);
        pace.delay_us.store(0, Ordering::Relaxed);
        let stats = Arc::new(ReceiverStats::default());
        let delay = AudioDelay::start(
            sink,
            clock,
            60,
            pace,
            Arc::new(AtomicBool::new(false)),
            stats.clone(),
        );
        let now = clock.now_us();
        // A minute in the future cannot be played inside the latency bound: drop, do not park the
        // queue behind it (a corrupt timestamp must not silence the link for the session).
        delay.push(&audio_payload(now + 60_000_000, 960, 0.5), now);
        assert_eq!(stats.audio_chunks_dropped.load(Ordering::Relaxed), 1);
        assert!(delay.line.queue.lock().chunks.is_empty());
        assert!(heard.lock().is_empty());
    }
}

#[cfg(test)]
mod handshake_limit_tests {
    use super::*;

    fn ip(last: u32) -> IpAddr {
        IpAddr::from(std::net::Ipv4Addr::from(0x0a00_0001 | last << 8))
    }

    #[test]
    fn twelve_handshakes_per_window_then_a_refusal_with_advice() {
        let limiter = HandshakeLimiter::new();
        let peer = ip(0);
        let now = Instant::now();
        for _ in 0..HANDSHAKE_LIMIT {
            assert!(limiter.check_at(peer, now).is_ok());
        }
        let refused = limiter
            .check_at(peer, now)
            .expect_err("13th must be refused");
        assert!(refused.retry_after <= HANDSHAKE_WINDOW);
        let msg = refused.message(peer);
        let peer_text = peer.to_string();
        assert!(msg.contains("PIN"), "{msg}");
        assert!(msg.contains(&peer_text), "{msg}");
        // Another address is unaffected.
        assert!(limiter.check_at(ip(1), now).is_ok());
        // The next window starts fresh.
        assert!(limiter.check_at(peer, now + HANDSHAKE_WINDOW).is_ok());
    }

    #[test]
    fn tracked_addresses_are_capped() {
        let limiter = HandshakeLimiter::new();
        let now = Instant::now();
        for i in 0..(HANDSHAKE_MAX_IPS as u32 + 20) {
            assert!(limiter
                .check_at(ip(i), now + Duration::from_millis(u64::from(i)))
                .is_ok());
        }
        assert!(
            limiter.tracked() <= HANDSHAKE_MAX_IPS,
            "tracked {} addresses",
            limiter.tracked()
        );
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
