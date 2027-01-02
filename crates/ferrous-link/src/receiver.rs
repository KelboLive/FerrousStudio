//! Receiving side: connects (by discovered name or address), decodes, and
//! reconnects automatically.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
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

/// Callback for decoded audio samples.
pub type AudioSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// What a receiver is doing right now, as a UI must show it.
///
/// AUDIT-LINK-FULL C10/L16: `connected` alone is not enough — a dead socket used to stay "connected"
/// for up to the 3 s session deadline, and a stalled decode orderer froze the picture while the
/// transport was perfectly healthy. The state is derived (see [`ReceiverStats::session_state`]) so a
/// surface never has to combine the flags itself:
///
/// * [`LinkSession::Connecting`] — no session has come up yet (first attempts, discovery, wrong PIN).
/// * [`LinkSession::Live`] — a session is up and a picture has been handed to the consumer.
/// * [`LinkSession::Recovering`] — a session is up but no picture yet: the first frame after a
///   (re)connect, or the keyframe a lossless/hardware link needs. The transport is fine; the picture
///   is not there yet, so the UI must not claim it is.
/// * [`LinkSession::Stalled`] — the session object still exists but nothing has arrived for
///   `STALL_AFTER`; `connected` is false in this state. If data resumes inside `SESSION_SILENCE`
///   the receiver returns to Live with the same session; otherwise it ends and reconnects.
/// * [`LinkSession::Reconnecting`] — between sessions, including the backoff wait. `retry_in_ms()`
///   says how long until the next attempt.
/// * [`LinkSession::Stopped`] — the receiver was dropped / the engine stopped the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSession {
    Connecting,
    Live,
    Recovering,
    Stalled,
    Reconnecting,
    Stopped,
}

impl LinkSession {
    /// Stable lowercase name for the engine state / FFI JSON / soak log.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Live => "live",
            Self::Recovering => "recovering",
            Self::Stalled => "stalled",
            Self::Reconnecting => "reconnecting",
            Self::Stopped => "stopped",
        }
    }

    pub(crate) const fn as_u8(self) -> u8 {
        match self {
            Self::Connecting => 0,
            Self::Live => 1,
            Self::Recovering => 2,
            Self::Stalled => 3,
            Self::Reconnecting => 4,
            Self::Stopped => 5,
        }
    }

    pub(crate) const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Live,
            2 => Self::Recovering,
            3 => Self::Stalled,
            4 => Self::Reconnecting,
            5 => Self::Stopped,
            _ => Self::Connecting,
        }
    }
}

impl std::fmt::Display for LinkSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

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
    /// Decode attempts that **failed** (the decoder returned no picture, a corrupt/oversized
    /// payload). AUDIT-LINK-FULL L7: this used to also count pictures the receive thread could not
    /// hand to a busy decoder, which made a healthy but overloaded receiver read as broken. Those
    /// are [`ReceiverStats::decode_backlog_drops`].
    pub decode_errors: AtomicU64,
    /// Pictures dropped because every decode worker was busy and the job queue was full — the
    /// receiver could not keep up, the decoder did nothing wrong. Also counted in
    /// [`ReceiverStats::frames_dropped`]. Unit: pictures.
    pub decode_backlog_drops: AtomicU64,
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
    /// out more than **one frame period** after they were due). AUDIT-LINK-FULL L5: the reference is
    /// the link's own frame period, not a fixed 5 ms, because the consumer polls on its own tick —
    /// at 60 Hz the poll alone puts the mean hand-off ~8.3 ms after `due`, so a 5 ms threshold
    /// labelled ~70 % of a healthy link "late" and the counter could not gate anything.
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
    /// sample queue caps, a due time too far in the future, or a post-stall batch larger than the
    /// mixer can hold — see [`ReceiverStats::audio_samples_cut`]). Cumulative across sessions; the
    /// counter C9 was missing, so an audio gap can be explained instead of guessed at.
    pub audio_chunks_dropped: AtomicU64,
    /// Interleaved samples removed from those chunks. AUDIT-LINK-FULL L6: the release thread hands
    /// the mixer at most 60 ms per call (the mixer's own per-channel queue is 60 ms and it discards
    /// the excess **silently**), so after a stall the oldest audio is cut here and counted, instead
    /// of disappearing inside `ferrous-audio` with `audio_chunks_dropped == 0`. Unit: interleaved
    /// samples (48 kHz stereo → 96 000/s).
    pub audio_samples_cut: AtomicU64,

    /// **The receive-side audio path, measured** (AUDIT-LINK-FULL §14.14).
    ///
    /// `audio_chunks_received` counts non-empty `AUDIO` messages that reached the jitter buffer;
    /// `audio_chunks_played` the ones handed to the sink; `audio_late_chunks` the ones whose mapped
    /// due time had already passed on arrival (they play immediately, which is a *shorter* hold, not
    /// a drop); `audio_underruns` the times the sink was starved for more than
    /// `AUDIO_UNDERRUN_AFTER_US`, with `audio_silence_ms` their total length. The current queue
    /// span is `audio_buffer_ms` — the buffer depth a soak plots over time to see clock drift.
    pub audio_chunks_received: AtomicU64,
    pub audio_chunks_played: AtomicU64,
    pub audio_late_chunks: AtomicU64,
    pub audio_underruns: AtomicU64,
    pub audio_silence_ms: AtomicU64,
    pub audio_buffer_ms: AtomicU32,
    /// The audio jitter buffer: the extra hold it adds on top of the pacer's delay (ms; 0 means
    /// audio rides the picture's clock), and the arrival-jitter p95 that sized it (ms).
    pub audio_hold_ms: AtomicU32,
    pub audio_jitter_ms: AtomicU32,
    /// How late the newest sink call was against its first chunk's due time (ms; 0 = on time). This
    /// is the *release* lateness, the only part of A/V sync this end can measure without the mixer:
    /// the audio's scheduled offset from the picture is `audio_hold_ms` by construction.
    pub audio_late_play_ms: AtomicU32,
    /// Clock drift between the two ends from the queue-depth slope over the last
    /// `AUDIO_DRIFT_WINDOW_US`, ppm (positive = the queue is growing). Only meaningful after the
    /// first minute and on a link whose queue is actually occupied; the 30-minute pair run is the
    /// measurement that decides whether a correction is needed.
    pub audio_drift_ppm: AtomicI32,

    /// Pictures the timeline is holding (the due-order queue plus the `current` picture), and the
    /// pixels they keep alive in system memory, bytes. AUDIT-LINK-FULL L8: this is the receiver's
    /// bounded "ring memory", so a soak can assert it instead of inferring it from the process
    /// working set (which also holds the pools and the shell). A 1080p BGRA picture is 8.29 MB, so
    /// the ceiling (32) is ~265 MB and the idle cap (~1) is ~8 MB; a picture kept on the GPU
    /// counts 0 here (its memory is VRAM, not this gauge).
    pub timeline_frames: AtomicU32,
    pub timeline_bytes: AtomicU64,
    /// The timeline's current **cap** on decoded pictures, and the hand-off p95 (µs) it was derived
    /// from (AUDIT-LINK-FULL §14.12). The cap is sized from the p95 and the link's frame period
    /// between a floor and a memory ceiling, so a quiet link holds a handful of pictures instead of
    /// the whole ring: e.g. "p95 29 ms, display 16.7 ms → 5 frames". `timeline_cap_p95_us` is 0 until
    /// the first adaptation.
    pub timeline_cap: AtomicU32,
    pub timeline_cap_p95_us: AtomicU64,

    /// C5(b)'s layer beneath the timeline trim: the JPEG decode workers give their pooled pictures
    /// back when nothing draws the source, and re-allocate on the resume.
    ///
    /// `decoder_pools_released` counts workers that released, `decoder_frames_released` and
    /// `decoder_bytes_released` what they gave back (8.29 MB per 1080p BGRA picture), and
    /// `decoder_frames_reacquired` the fresh pictures allocated on the resume. The two `pooled_*`
    /// are the **current** gauge (all workers summed), so an idle run can show the pool empty
    /// rather than trusting the cumulative counters alone.
    pub decoder_pools_released: AtomicU64,
    pub decoder_frames_released: AtomicU64,
    pub decoder_bytes_released: AtomicU64,
    pub decoder_frames_reacquired: AtomicU64,
    pub decoder_pooled_frames: AtomicU32,
    pub decoder_pooled_bytes: AtomicU64,
    /// The rest of the receive-side idle release (C5b, the layer beneath the timeline trim):
    /// `JpegDecoder::planar` (per worker decode target), the record `BodyPool`, the lossless
    /// decoder's two working frames, the BGRA conversion cache and the native stream decoder's
    /// NV12 `FramePool`. Each is counted separately so the saving is attributable; the
    /// `timeline_*` gauge above covers the timeline itself.
    pub decoder_scratch_bytes_released: AtomicU64,
    pub decode_bodies_released: AtomicU64,
    pub decode_bodies_bytes_released: AtomicU64,
    pub lossless_frames_released: AtomicU64,
    pub lossless_bytes_released: AtomicU64,
    pub bgra_cache_bytes_released: AtomicU64,
    pub native_pool_frames_released: AtomicU64,
    pub native_pool_bytes_released: AtomicU64,

    /// The receiving socket's kernel buffer sizes at connect, bytes (AUDIT-LINK-FULL L1), as
    /// `getsockopt` reports them after `protocol::tune_socket`. The sender can only see its own send
    /// buffer, so the receiver publishes the other half of the honest worst-case backlog:
    /// `sender queue + sender SO_SNDBUF + this SO_RCVBUF`. Capacity, not occupancy; with autotuning
    /// on, the window the stack actually uses can grow past this baseline during the session.
    pub socket_send_bytes: AtomicU64,
    pub socket_recv_bytes: AtomicU64,

    /// How long the *current* session has been connected (0 when not connected). The monotonic start
    /// instant is also what [`ReceiverStats::connected_secs`] subtracts; it is cleared on disconnect.
    connected_since: Mutex<Option<Instant>>,

    /// The receiver's live state, in [`LinkSession::as_u8`] form (C10). `Live` also means
    /// "`awaiting_picture` may be true", which [`ReceiverStats::session_state`] reports as
    /// [`LinkSession::Recovering`].
    state: AtomicU8,
    /// A picture has not been handed to the consumer yet in this session (the first frame after a
    /// connect, or the keyframe a lossless/hardware link needs). Cleared by `record_displayed`.
    awaiting_picture: AtomicBool,
    /// A message arrived in this session; the reconnect loop uses it to tell "this session came up"
    /// from "the attempt never connected" without reading the volatile `connected` flag.
    had_message: AtomicBool,
    /// Consecutive attempts since the last session that reached a message. Drives the backoff and is
    /// published so a UI can say "attempt 6, next in 1.8 s".
    attempts: AtomicU32,
    /// When the next attempt is due, for [`ReceiverStats::retry_in_ms`]; `None` while not waiting.
    retry_until: Mutex<Option<Instant>>,

    /// Pictures the decode orderer skipped because one sequence number was never answered (L16).
    /// One event, however many pictures were waiting; `orderer_stall_ms` is the longest wait.
    pub orderer_stalls: AtomicU64,
    pub orderer_stall_ms: AtomicU32,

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
    /// The link's own frame period, µs, from the session's Hello (`begin_quality`). The reference
    /// for [`ReceiverStats::frames_late`] (L5): a picture is late when it missed its own slot, not
    /// when the consumer's poll phase made it a few milliseconds late.
    period_us: AtomicU64,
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
            decode_backlog_drops: AtomicU64::new(0),
            error: Mutex::new(None),
            frames_received: AtomicU64::new(0),
            frames_decoded: AtomicU64::new(0),
            frames_displayed: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
            frames_late: AtomicU64::new(0),
            frames_idle_skipped: AtomicU64::new(0),
            stale_frame_polls: AtomicU64::new(0),
            audio_chunks_dropped: AtomicU64::new(0),
            audio_samples_cut: AtomicU64::new(0),
            audio_chunks_received: AtomicU64::new(0),
            audio_chunks_played: AtomicU64::new(0),
            audio_late_chunks: AtomicU64::new(0),
            audio_underruns: AtomicU64::new(0),
            audio_silence_ms: AtomicU64::new(0),
            audio_buffer_ms: AtomicU32::new(0),
            audio_hold_ms: AtomicU32::new(0),
            audio_jitter_ms: AtomicU32::new(0),
            audio_late_play_ms: AtomicU32::new(0),
            audio_drift_ppm: AtomicI32::new(0),
            timeline_frames: AtomicU32::new(0),
            timeline_bytes: AtomicU64::new(0),
            timeline_cap: AtomicU32::new(0),
            timeline_cap_p95_us: AtomicU64::new(0),
            decoder_pools_released: AtomicU64::new(0),
            decoder_frames_released: AtomicU64::new(0),
            decoder_bytes_released: AtomicU64::new(0),
            decoder_frames_reacquired: AtomicU64::new(0),
            decoder_pooled_frames: AtomicU32::new(0),
            decoder_pooled_bytes: AtomicU64::new(0),
            decoder_scratch_bytes_released: AtomicU64::new(0),
            decode_bodies_released: AtomicU64::new(0),
            decode_bodies_bytes_released: AtomicU64::new(0),
            lossless_frames_released: AtomicU64::new(0),
            lossless_bytes_released: AtomicU64::new(0),
            bgra_cache_bytes_released: AtomicU64::new(0),
            native_pool_frames_released: AtomicU64::new(0),
            native_pool_bytes_released: AtomicU64::new(0),
            socket_send_bytes: AtomicU64::new(0),
            socket_recv_bytes: AtomicU64::new(0),
            state: AtomicU8::new(LinkSession::Connecting.as_u8()),
            awaiting_picture: AtomicBool::new(false),
            had_message: AtomicBool::new(false),
            attempts: AtomicU32::new(0),
            retry_until: Mutex::new(None),
            orderer_stalls: AtomicU64::new(0),
            orderer_stall_ms: AtomicU32::new(0),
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
            period_us: AtomicU64::new(1_000_000 / 60),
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

    /// Whether receive-path timing is enabled.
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
        // The same period is what "late" is measured against (L5).
        self.period_us
            .store(1_000_000 / u64::from(fps.max(1)), Ordering::Relaxed);
    }

    /// What the receiver is doing right now (C10/L16). Derived, so a UI never has to combine
    /// `connected` with anything: a live session that has not shown a picture yet is
    /// [`LinkSession::Recovering`], and a dead transport is [`LinkSession::Stalled`] or
    /// [`LinkSession::Reconnecting`] — never "live".
    pub fn session_state(&self) -> LinkSession {
        match LinkSession::from_u8(self.state.load(Ordering::Relaxed)) {
            LinkSession::Live if self.awaiting_picture.load(Ordering::Relaxed) => {
                LinkSession::Recovering
            }
            other => other,
        }
    }

    /// A session is up and the transport delivered something within `STALL_AFTER`. False while
    /// stalled, reconnecting, stopped, and before the first session.
    pub fn is_live(&self) -> bool {
        matches!(
            self.session_state(),
            LinkSession::Live | LinkSession::Recovering
        )
    }

    /// True while a session is up but has not handed a picture to the consumer yet: the first frame
    /// after a (re)connect, or the keyframe a lossless/hardware link has to wait for. This is the
    /// "recovering" half of C10: the transport is fine, the picture is not there yet.
    pub fn awaiting_picture(&self) -> bool {
        self.awaiting_picture.load(Ordering::Relaxed)
    }

    /// Consecutive connection attempts since the last session that reached a message (0 after a live
    /// session). The backoff and the UI both read it.
    pub fn attempt(&self) -> u32 {
        self.attempts.load(Ordering::Relaxed)
    }

    /// Milliseconds until the next attempt while [`LinkSession::Reconnecting`], else 0.
    pub fn retry_in_ms(&self) -> u32 {
        let until = *self.retry_until.lock();
        until.map_or(0, |at| {
            millis_u32(at.saturating_duration_since(Instant::now()))
        })
    }

    /// Publishes the state; keeps `connected` in step so a consumer that only knows that flag can
    /// never show "live" through a dead socket (C10). `Stalled` and `Reconnecting` are not connected.
    pub(crate) fn set_state(&self, next: LinkSession) {
        self.state.store(next.as_u8(), Ordering::Relaxed);
        if matches!(next, LinkSession::Live | LinkSession::Recovering) {
            self.connected.store(true, Ordering::Relaxed);
        } else {
            self.connected.store(false, Ordering::Relaxed);
            if next != LinkSession::Stalled {
                // A stall keeps the session (and its clock) alive; ending one does not.
                self.awaiting_picture.store(false, Ordering::Relaxed);
            }
        }
    }

    /// Nothing has arrived for `STALL_AFTER` but the session still exists: report it immediately
    /// instead of waiting out the 3 s session deadline (C10). `connected` goes false here.
    pub(crate) fn mark_stalled(&self) {
        if self.state.load(Ordering::Relaxed) == LinkSession::Live.as_u8() {
            log::warn!(
                "Ferrous Link: no data for {} ms; the link is stalled",
                STALL_AFTER.as_millis()
            );
            self.set_state(LinkSession::Stalled);
        }
    }

    /// Data arrived again inside the session: back to live (the picture may still be missing, which
    /// `awaiting_picture` reports as `Recovering`).
    pub(crate) fn mark_resumed(&self) {
        if self.state.load(Ordering::Relaxed) == LinkSession::Stalled.as_u8() {
            log::info!("Ferrous Link: data resumed; the link is live again");
            self.set_state(LinkSession::Live);
        }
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

    /// One poll was handed the same picture (timeline serial) as the previous poll. Allocation-free.
    #[inline]
    pub(crate) fn record_stale_poll(&self) {
        if !self.timing_enabled() {
            return;
        }
        self.stale_frame_polls.fetch_add(1, Ordering::Relaxed);
    }

    /// C5(b): a decode worker gave its idle pooled pictures back. `pictures`/`bytes` are what only
    /// its pool was keeping alive (see `FramePool::clear`). Rare (one per idle edge), so this is not
    /// on the per-picture path and is counted even when timing is off: the release still happened.
    pub(crate) fn record_decoder_release(&self, pictures: usize, bytes: usize) {
        if pictures == 0 {
            return;
        }
        self.decoder_pools_released.fetch_add(1, Ordering::Relaxed);
        self.decoder_frames_released
            .fetch_add(pictures as u64, Ordering::Relaxed);
        self.decoder_bytes_released
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    /// C5(b): a worker allocated fresh pictures after an idle release (the next decode). Counted as
    /// pictures, because the cost is per picture first-touched, not per worker.
    pub(crate) fn record_decoder_reacquired(&self, pictures: u64) {
        if pictures == 0 {
            return;
        }
        self.decoder_frames_reacquired
            .fetch_add(pictures, Ordering::Relaxed);
    }

    /// Keeps the summed current-pool gauge in step with **this worker's** contribution. Each worker
    /// owns one `reported` pair and only ever sends its own delta, so the atomics stay exact without
    /// a lock on the decode path.
    pub(crate) fn note_decoder_pool(&self, reported: &mut (u32, u64), now: (u32, u64)) {
        if now.0 >= reported.0 {
            self.decoder_pooled_frames
                .fetch_add(now.0 - reported.0, Ordering::Relaxed);
        } else {
            self.decoder_pooled_frames
                .fetch_sub(reported.0 - now.0, Ordering::Relaxed);
        }
        if now.1 >= reported.1 {
            self.decoder_pooled_bytes
                .fetch_add(now.1 - reported.1, Ordering::Relaxed);
        } else {
            self.decoder_pooled_bytes
                .fetch_sub(reported.1 - now.1, Ordering::Relaxed);
        }
        *reported = now;
    }

    /// A new session starts: the previous workers are gone, so their gauge entries would never be
    /// subtracted. The cumulative counters stay (they are lifetime totals).
    pub(crate) fn reset_decoder_pools(&self) {
        self.decoder_pooled_frames.store(0, Ordering::Relaxed);
        self.decoder_pooled_bytes.store(0, Ordering::Relaxed);
    }

    /// C5(b): the per-worker decode target (`JpegDecoder::planar`) was dropped. Working memory, so
    /// it is measured separately from the pooled pictures.
    pub(crate) fn record_decoder_scratch(&self, bytes: usize) {
        if bytes > 0 {
            self.decoder_scratch_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// C5(b): record bodies drained from the `BodyPool` while idle. Counted in bodies, not pictures:
    /// one picture is one record body on the wire, but the body is also reused for audio/control.
    pub(crate) fn record_idle_bodies(&self, bodies: usize, bytes: usize) {
        if bodies > 0 {
            self.decode_bodies_released
                .fetch_add(bodies as u64, Ordering::Relaxed);
            self.decode_bodies_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// C5(b): the lossless decoder's reference and decompress target were dropped.
    pub(crate) fn record_lossless_scratch(&self, frames: usize, bytes: usize) {
        if frames > 0 {
            self.lossless_frames_released
                .fetch_add(frames as u64, Ordering::Relaxed);
            self.lossless_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// C5(b): the `LinkReceiver::bgra` conversion cache was cleared.
    pub(crate) fn record_bgra_cache(&self, bytes: usize) {
        if bytes > 0 {
            self.bgra_cache_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// C5(b): the native hardware-stream decoder's NV12 `FramePool` was cleared between access units.
    pub(crate) fn record_native_pool(&self, frames: usize, bytes: usize) {
        if frames > 0 {
            self.native_pool_frames_released
                .fetch_add(frames as u64, Ordering::Relaxed);
            self.native_pool_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// The decode orderer gave up waiting for a missing sequence number (L16). One event however
    /// many pictures were waiting behind it; `orderer_stall_ms` keeps the longest wait, so a UI can
    /// say "froze for 1.2 s" instead of showing nothing.
    pub(crate) fn record_orderer_stall(&self, waited: Duration) {
        self.orderer_stalls.fetch_add(1, Ordering::Relaxed);
        self.orderer_stall_ms
            .fetch_max(millis_u32(waited), Ordering::Relaxed);
    }

    /// A connection attempt reached its first message: latch how long it took, start the session's
    /// connected clock, and count it as a reconnection when a previous session had ended.
    ///
    /// Also the transition to `Live`/`Recovering` (C10): the session is up, but no picture has been
    /// handed over yet in it, so [`ReceiverStats::session_state`] reports `Recovering` until
    /// `record_displayed` runs.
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
        self.awaiting_picture.store(true, Ordering::Relaxed);
        self.had_message.store(true, Ordering::Relaxed);
        self.attempts.store(0, Ordering::Relaxed);
        *self.retry_until.lock() = None;
        self.set_state(LinkSession::Live);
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
        *self.connected_since.lock() = None;
        self.awaiting_picture.store(false, Ordering::Relaxed);
        self.set_state(LinkSession::Reconnecting);
    }

    /// Whether the session that just ended had reached a message (used by the reconnect loop to tell
    /// a dead session from an attempt that never connected). Clears the flag for the next attempt.
    pub(crate) fn take_had_message(&self) -> bool {
        self.had_message.swap(false, Ordering::Relaxed)
    }

    /// The reconnect loop is about to wait `delay` before its next attempt (C10): publish the state
    /// and the countdown so the UI can say "reconnecting, next in 1.8 s" instead of showing a
    /// frozen picture as live.
    pub(crate) fn begin_retry_wait(&self, ever_connected: bool, delay: Duration) {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        let until = Instant::now() + delay;
        *self.retry_until.lock() = Some(until);
        self.set_state(if ever_connected {
            LinkSession::Reconnecting
        } else {
            LinkSession::Connecting
        });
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
        // A picture reached the consumer: the session is no longer "recovering" (C10).
        self.awaiting_picture.store(false, Ordering::Relaxed);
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
        // "Late" means it missed its own frame slot (L5): the consumer's tick adds 0…1 period, so
        // only beyond a whole period does the picture actually arrive a slot behind. The old fixed
        // 5 ms was below one tick and saturated at ~0.7 on a healthy 60 Hz link.
        let period_us = self.period_us.load(Ordering::Relaxed).max(1);
        let late = stamp.late || age_us > period_us.saturating_add(DISPLAY_LATE_US);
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

    /// The link's own frame period in microseconds (from the session's Hello), i.e. what
    /// [`ReceiverStats::frames_late`] is measured against. 16 667 until a session starts.
    pub fn frame_period_us(&self) -> u64 {
        self.period_us.load(Ordering::Relaxed).max(1)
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
            "state {} | frames recv {} dec {} disp {} drop {} late {} idle {} stale {} | recv->decode p50 {:.2} ms / p95 {:.2} ms | recv->display p50 {:.2} ms / p95 {:.2} ms | handoff p50 {:.2} ms / p95 {:.2} ms / max {:.2} ms ({} samples) | ring cap {} (p95 {} ms) | audio recv {} played {} late {} dropped {} cut {} underruns {} silence {} ms | audio buffer {} ms (hold {} ms of jitter {} ms) | decode backlog {} | decode pools {} pics / {:.1} MB now, released {} ({} pics / {:.1} MB), reacquired {}, scratch {:.1} MB, bodies {} ({:.1} MB), lossless {} ({:.1} MB), bgra {:.1} MB, native {} ({:.1} MB) | orderer stalls {} ({} ms) | {}",
            self.session_state(),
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
            self.timeline_cap.load(Ordering::Relaxed),
            self.timeline_cap_p95_us.load(Ordering::Relaxed) as f64 / 1000.0,
            self.audio_chunks_received.load(Ordering::Relaxed),
            self.audio_chunks_played.load(Ordering::Relaxed),
            self.audio_late_chunks.load(Ordering::Relaxed),
            self.audio_chunks_dropped.load(Ordering::Relaxed),
            self.audio_samples_cut.load(Ordering::Relaxed),
            self.audio_underruns.load(Ordering::Relaxed),
            self.audio_silence_ms.load(Ordering::Relaxed),
            self.audio_buffer_ms.load(Ordering::Relaxed),
            self.audio_hold_ms.load(Ordering::Relaxed),
            self.audio_jitter_ms.load(Ordering::Relaxed),
            self.decode_backlog_drops.load(Ordering::Relaxed),
            self.decoder_pooled_frames.load(Ordering::Relaxed),
            self.decoder_pooled_bytes.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.decoder_pools_released.load(Ordering::Relaxed),
            self.decoder_frames_released.load(Ordering::Relaxed),
            self.decoder_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.decoder_frames_reacquired.load(Ordering::Relaxed),
            self.decoder_scratch_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.decode_bodies_released.load(Ordering::Relaxed),
            self.decode_bodies_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.lossless_frames_released.load(Ordering::Relaxed),
            self.lossless_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.bgra_cache_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.native_pool_frames_released.load(Ordering::Relaxed),
            self.native_pool_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.orderer_stalls.load(Ordering::Relaxed),
            self.orderer_stall_ms.load(Ordering::Relaxed),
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
/// every render tick shows the newest frame that is due, give or take the one that only just became
/// due (see [`Timeline::pictures_due`]). Network and decode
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
    /// How many decoded pictures may wait before the oldest is dropped (AUDIT-LINK-FULL L8/§14.12).
    /// Starts at the ceiling and adapts from the measured hand-off p95 between [`TIMELINE_FLOOR`]
    /// and [`TIMELINE_CEILING`]; published as `timeline_cap` with the p95 that produced it.
    cap: usize,
    /// The GPU ring depth of this session's hardware link, when it has one (§14.20): every picture the
    /// timeline holds pins one of those textures, so the cap is further limited to leave the decoder a
    /// slot to publish into. `None` for a session that cannot keep pictures on the GPU.
    ring_slots: Option<usize>,
    /// A picture that became due together with the one before it waits its turn until then (see
    /// [`Timeline::pictures_due`]).
    held_until_us: u64,
    /// The first poll of this tick.
    tick_us: u64,
    /// When the consumer last said that a new frame of its own begins ([`Timeline::next_turn`]).
    /// While it does, asking for the picture never moves on to the next one.
    turn_us: Option<u64>,
    /// How many times the picture to show has changed (see [`Timeline::turns`]).
    turns: u64,
    /// When the cap was last re-derived, so the p95 window is sampled once a second, not per frame.
    last_adapt: Instant,
}

/// The floor of the adaptive timeline cap: enough for the picture being shown, one decode in
/// flight, the pacer's minimum hold and a small burst, at any sane frame rate.
const TIMELINE_FLOOR: usize = 4;
/// The ceiling of the adaptive cap — **also the memory bound**: at 1080p BGRA one picture is
/// 8.29 MB, so 32 + the current one is ≤ 273 MB (100 MB as NV12). The cap never exceeds this
/// whatever the p95 says.
///
/// More waiting than this means nobody is taking frames (the source isn't on screen): drop the oldest
/// rather than hold seconds of video. The jitter delay never exceeds 150 ms (9 to 22 frames at 60 to
/// 144 fps), so the ceiling never costs a live picture, and a 1080p picture is 3 MB (NV12) to 8 MB
/// (BGRA): the old 240 held up to 2 GB when a Link source was running but not drawn.
///
/// The enforced cap is `Timeline::cap`: it starts here and adapts down to what the measured p95 needs
/// (see [`timeline_cap_for`]) — a quiet link keeps a handful of pictures instead of 32.
const TIMELINE_CEILING: usize = 32;
/// A few pictures of headroom on top of the p95-derived cover: the one being shown, one finishing
/// decode, and one arriving in the same tick.
const TIMELINE_SLACK: usize = 2;
/// How much of the measured hand-off p95 the ring must cover. `p95` is the age of a picture when it
/// is displayed, and the pacer's jitter delay is part of it, so this scales with the delay the link
/// is actually using; 1.5 leaves room for a burst without keeping seconds of stale video.
const TIMELINE_COVER: f64 = 1.5;
/// How often the cap is re-derived from the 512-sample hand-off window. One second: the window is
/// ~8 s at 60 fps, so reacting faster would only add noise.
const TIMELINE_ADAPT: Duration = Duration::from_secs(1);

/// The timeline's cap from the measured hand-off p95 and the link's own frame period:
/// `ceil(p95 × TIMELINE_COVER / period) + TIMELINE_SLACK`, clamped to
/// [`TIMELINE_FLOOR`]..=[`TIMELINE_CEILING`]. A pure function so the rule is testable and the pair
/// run adjusts `TIMELINE_COVER`/`TIMELINE_SLACK` rather than code.
fn timeline_cap_for(p95_us: u64, period_us: u64) -> usize {
    let period = period_us.max(1) as f64;
    let cover = (p95_us as f64 * TIMELINE_COVER / period).ceil() as usize;
    // Saturating: a corrupt/extreme p95 must clamp to the ceiling, not overflow.
    cover
        .saturating_add(TIMELINE_SLACK)
        .clamp(TIMELINE_FLOOR, TIMELINE_CEILING)
}

/// Hysteresis for the cap: **raise at once** (a jittery link must never drop a picture it could
/// hold), **lower one frame per adapt tick** and only when the target is more than one frame below
/// (a p95 hovering on a boundary must not make the cap flap). A stable link therefore settles at
/// the target (or one frame above it) and stops moving.
fn timeline_cap_step(current: usize, target: usize) -> usize {
    if target > current {
        target
    } else if target + 1 < current {
        current - 1
    } else {
        current
    }
}

/// Measurement switch for the ring clamp (AUDIT-LINK-FULL §14.20, `link_gpu_bench ab ... clamp`):
/// `Some(false)` restores the shape before it - the cap never limited by the GPU ring. **Not a
/// setting**: the app never calls it, and the shipping rule is the clamp.
static CAP_CLAMP_OFF: AtomicBool = AtomicBool::new(false);

/// Turns the ring clamp off (`Some(false)`) or back to the shipping rule (`None`/`Some(true)`), for
/// an A/B of the "one drop instead of one fallback" trade. Read by `Timeline::cap_limit`.
pub fn set_cap_clamp_for_measurement(on: Option<bool>) {
    CAP_CLAMP_OFF.store(matches!(on, Some(false)), Ordering::Relaxed);
}

fn cap_clamp_enabled() -> bool {
    !CAP_CLAMP_OFF.load(Ordering::Relaxed)
}

/// The GPU ring depth a hardware link's decoder will use (`gpu_ring::slots()`, which a measurement may
/// override), or `None` where there is no GPU ring (AUDIT-LINK-FULL §14.20).
#[cfg(windows)]
fn gpu_ring_depth() -> Option<usize> {
    Some(crate::gpu_ring::slots())
}

#[cfg(not(windows))]
fn gpu_ring_depth() -> Option<usize> {
    None
}

/// A consumer that has not asked for a picture for this long has stopped drawing the source. At that
/// point the ring is trimmed to one picture and the receive path skips the decode entirely (C5):
/// an un-drawn 1080p Link source used to hold ~265 MB and decode 60 pictures a second for nobody.
const IDLE_AFTER_US: u64 = 1_000_000;

/// A consumer that has not called [`LinkReceiver::next_turn`] for this long is one that only asks.
const TURN_GONE_US: u64 = 250_000;

/// How often a resumed lossless link re-asks for a keyframe while the chain is down. One request is
/// a 5-byte record; asking per picture would be noise on a link that already carries 60 records/s.
const WANT_KEY_EVERY: Duration = Duration::from_millis(500);

/// How long a resumed lossless link waits for the keyframe before treating the request as lost.
///
/// The encoder starts a new chain on its own every 120 pictures (~2 s at 60 fps), so a peer that
/// ignores `WANT_KEY` (an older build) still recovers inside this window. Past it the recovery is
/// a reconnect, which forces a keyframe on the join path — the same lever a late joiner uses.
const KEY_WAIT_MAX: Duration = Duration::from_millis(3_000);

/// What the receive loop does with one picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Hand it to the decoder.
    Decode,
    /// Drop it: nothing is drawing the source (or the chain is down).
    Skip,
    /// Drop it, and this is the moment to ask the sender for a keyframe.
    SkipAndAsk,
}

/// The receive-side idle gate (C5(b)).
///
/// While nothing draws the source the reader stops handing pictures to the decoder — the same
/// [`IDLE_AFTER_US`] threshold [`Timeline::trim_idle`] uses for the ring, so the CPU and the memory
/// decisions cannot disagree. Nothing polls: the gate is stepped only when a record arrives, and at
/// that point it is one clock read plus a comparison.
///
/// Resuming is codec-dependent. JPEG pictures are independent, so the next one decodes as usual. A
/// lossless picture is a delta against the last decoded one, and the ones skipped during the pause
/// are gone — decoding a later delta against a stale reference would paint garbage. So a chained
/// codec's gate stays shut until a **keyframe** arrives, and the sender is asked for one with
/// [`kind::WANT_KEY`] (which an older peer ignores; see the key-wait deadline).
#[derive(Default)]
struct IdleGate {
    /// Pictures are being dropped because nothing is drawing the source.
    idle: bool,
    /// The pause broke a delta chain: only a keyframe may restart it.
    awaiting_key: bool,
    /// When the last `WANT_KEY` went out.
    asked: Option<Instant>,
    /// When the wait for that keyframe started (the resume), for [`KEY_WAIT_MAX`].
    waiting_since: Option<Instant>,
    /// A picture was dropped since the last one that was decoded: "the same as before" then means a
    /// picture this side never had.
    missed: bool,
}

impl IdleGate {
    /// Whether to ask the sender for a whole picture now; at most every [`WANT_KEY_EVERY`].
    fn ask(&mut self, now: Instant) -> bool {
        let due = self
            .asked
            .is_none_or(|t| now.saturating_duration_since(t) >= WANT_KEY_EVERY);
        if due {
            self.asked = Some(now);
        }
        due
    }

    /// Leaves the pause: a chain cannot continue from a picture that was never decoded.
    fn resume(&mut self, chained: bool, now: Instant) {
        if self.idle {
            self.idle = false;
            self.awaiting_key = chained;
            self.waiting_since = chained.then_some(now);
            self.asked = None; // the first message after a resume asks at once
        }
    }

    /// The sender says its picture has not changed. True when it has to send it all the same: the
    /// scene changed and came to rest while nobody was looking here.
    fn repeat(&mut self, idle: bool, chained: bool, now: Instant) -> bool {
        if idle || !self.missed {
            return false;
        }
        self.resume(chained, now);
        self.ask(now)
    }

    /// A picture could not be read, and the ones after it build on it.
    fn chain_broke(&mut self, now: Instant) {
        if !self.awaiting_key {
            self.awaiting_key = true;
            self.waiting_since = Some(now);
            self.asked = None;
            self.missed = true;
        }
    }

    /// The bytes of a video stream arrive. A decoder cannot go on after a gap: it would smear the next
    /// pictures over the last one it had, until the next keyframe (a minute away when the scene is
    /// still). So it starts again from one, and the sender is asked for it. `joins` says that these
    /// bytes begin with one.
    fn stream(&mut self, idle: bool, joins: impl FnOnce() -> bool, now: Instant) -> Step {
        if !idle && self.idle {
            self.resume(true, now);
        }
        let key = !idle && self.awaiting_key && joins();
        self.step(idle, true, key, now)
    }

    /// One picture arrives. `idle` is [`Timeline::trim_idle`]'s answer, `chained` says the codec's
    /// pictures form a delta chain (lossless), and `key` says this picture starts a new one.
    fn step(&mut self, idle: bool, chained: bool, key: bool, now: Instant) -> Step {
        if idle {
            // Staying (or going back) to sleep: there is nothing to resume, so drop the wait too.
            self.idle = true;
            self.awaiting_key = false;
            self.waiting_since = None;
            self.missed = true;
            return Step::Skip;
        }
        self.resume(chained, now);
        if self.awaiting_key {
            if key {
                self.awaiting_key = false;
                self.waiting_since = None;
                self.missed = false;
                return Step::Decode;
            }
            self.missed = true;
            return if self.ask(now) {
                Step::SkipAndAsk
            } else {
                Step::Skip
            };
        }
        self.missed = false;
        Step::Decode
    }

    /// The keyframe an awaited chain needs has not arrived inside [`KEY_WAIT_MAX`]: the request went
    /// to a peer that does not answer it, so the session falls back to a reconnect.
    fn key_wait_expired(&self, now: Instant) -> bool {
        self.waiting_since
            .is_some_and(|t| now.saturating_duration_since(t) > KEY_WAIT_MAX)
    }
}

impl Timeline {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_stats(None)
    }

    /// The receive-path timing counters are updated when a new picture is handed out.
    pub(crate) fn with_stats(stats: Option<Arc<ReceiverStats>>) -> Self {
        if let Some(stats) = &stats {
            // Until the first p95 exists the cap is the ceiling: the safe (memory-bounded) value.
            stats
                .timeline_cap
                .store(TIMELINE_CEILING as u32, Ordering::Relaxed);
        }
        Self {
            clock: Clock::new(),
            queue: Default::default(),
            current: None,
            stats,
            next_seq: 0,
            handed_seq: None,
            session: 0,
            last_take_us: None,
            cap: TIMELINE_CEILING,
            ring_slots: None,
            held_until_us: 0,
            tick_us: 0,
            turn_us: None,
            turns: 0,
            last_adapt: Instant::now(),
        }
    }

    /// Microseconds on the local presentation clock.
    pub(crate) fn now_us(&self) -> u64 {
        self.clock.now_us()
    }

    /// Tells the timeline how many GPU ring slots this session has (AUDIT-LINK-FULL §14.20), or
    /// `None` for a session that cannot keep pictures on the GPU (every non-hardware link).
    ///
    /// A picture the timeline holds pins its shared texture until the consumer lets go, so the
    /// timeline alone can fill the ring and leave the decoder no slot to publish the next picture
    /// into - measured: 208 `slot_busy` events per 1000 when the queue sat at the floor, against 17
    /// when it sat lower, because the ring (4) and [`TIMELINE_FLOOR`] (4) were the same number. The
    /// cap is therefore limited to what leaves the decoder a slot (see [`Self::cap_limit`]), which
    /// costs one picture in the deepest burst instead of a bigger ring in VRAM.
    pub(crate) fn set_ring_depth(&mut self, slots: Option<usize>) {
        self.ring_slots = slots;
        let limit = self.cap_limit();
        if self.cap > limit {
            self.cap = limit;
            if let Some(stats) = &self.stats {
                stats.timeline_cap.store(self.cap as u32, Ordering::Relaxed);
            }
        }
    }

    /// The most pictures the cap may hold right now. The timeline holds `queue + 1` pictures (the
    /// one showing), and publishing the next needs one more slot, so `cap + 2 ≤ ring slots` is the
    /// most a hardware link may hold: `cap ≤ slots - 2`. `None` (or GPU pictures switched off
    /// mid-session, when the ring is not used) leaves the adaptive [`TIMELINE_CEILING`].
    fn cap_limit(&self) -> usize {
        match self.ring_slots {
            Some(slots) if cap_clamp_enabled() && crate::gpu_frames().is_some() => {
                slots.saturating_sub(2).max(1)
            }
            _ => TIMELINE_CEILING,
        }
    }

    /// Re-derives the picture cap from the measured hand-off p95, at most once per
    /// [`TIMELINE_ADAPT`] (AUDIT-LINK-FULL §14.12).
    ///
    /// The p95 is the age of a picture when the consumer took it, and it contains the pacer's jitter
    /// delay — the very thing that makes decoded pictures wait — so the cap grows with the delay the
    /// link is actually using. Until a sample exists the cap stays at the ceiling; the step is
    /// `raise at once, lower one frame per tick` (see [`timeline_cap_step`]), and the result is
    /// finally limited to what the GPU ring can serve (§14.20).
    fn adapt_cap(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_adapt) < TIMELINE_ADAPT {
            return;
        }
        self.last_adapt = now;
        let Some(stats) = &self.stats else { return };
        let Some(handoff) = stats.handoff_latency() else {
            return;
        };
        if handoff.samples == 0 {
            return;
        }
        let target = timeline_cap_for(handoff.p95_us, stats.frame_period_us());
        self.cap = timeline_cap_step(self.cap, target).min(self.cap_limit());
        stats.timeline_cap.store(self.cap as u32, Ordering::Relaxed);
        stats
            .timeline_cap_p95_us
            .store(handoff.p95_us, Ordering::Relaxed);
    }

    /// The cap currently enforced, pictures. (Tests read it; the UI reads the published copy.)
    #[cfg(test)]
    fn cap(&self) -> usize {
        self.cap
    }

    /// Publishes the ring's occupancy (L8) into [`ReceiverStats`]: how many pictures it holds and
    /// how many bytes of system pixels they keep alive. Recomputed rather than maintained as a
    /// running total, so it cannot drift when a drop path forgets to subtract; at most
    /// [`TIMELINE_CEILING`] + 1 entries, on the receive/poll path, so it is a handful of loads.
    fn publish_retained(&self) {
        let Some(stats) = &self.stats else { return };
        if !stats.timing_enabled() {
            return;
        }
        let mut frames = 0u32;
        let mut bytes = 0u64;
        for (_, frame, _) in &self.queue {
            if let Some(f) = frame {
                frames += 1;
                bytes += frame_bytes(f);
            }
        }
        if let Some((f, _)) = &self.current {
            frames += 1;
            bytes += frame_bytes(f);
        }
        stats.timeline_frames.store(frames, Ordering::Relaxed);
        stats.timeline_bytes.store(bytes, Ordering::Relaxed);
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
            self.turns += 1;
        }
        self.publish_retained();
        true
    }

    /// `frame: None` repeats the picture already showing.
    fn push(&mut self, due: u64, frame: Option<VideoFrame>, mut stamp: FrameStamp) {
        // §14.12: the cap follows the measured p95 (once a second, not per picture).
        self.adapt_cap(Instant::now());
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
        // fallback "current" (as before) and count the ones it superseded as dropped. The cap is
        // the adaptive one (§14.12), never above `TIMELINE_CEILING`, and for a GPU link also never
        // above what its ring can serve (§14.20).
        let cap = self.cap;
        let mut fallback: Option<(VideoFrame, FrameStamp)> = None;
        while self.queue.len() > cap {
            let (_, frame, stamp) = self.queue.pop_front().expect("len > 0");
            if let Some(f) = frame {
                if let Some((_, _)) = fallback.replace((f, stamp)) {
                    if let Some(stats) = &self.stats {
                        stats.record_dropped();
                    }
                }
            }
        }
        if let Some((frame, stamp)) = fallback {
            self.turns += 1;
            // The picture showing is replaced by the newest of the overflow. If the consumer never
            // took it, it is a lost picture - the same rule `trim_idle` applies - so the clamp's cost
            // (§14.20) is counted rather than disappearing.
            if let Some((_, old)) = self.current.replace((frame, stamp)) {
                if self.handed_seq != Some(old.seq) {
                    if let Some(stats) = &self.stats {
                        stats.record_dropped();
                    }
                }
            }
        }
        self.publish_retained();
    }

    /// The newest frame whose time has come. `nv12_only` matches
    /// [`LinkReceiver::latest_nv12_frame`]: a picture the caller cannot take is not counted as
    /// displayed (it stays available for a later `latest_frame` call).
    /// Drops the queue and the picture that is showing. Called when the connection ends: the last
    /// frame must not outlive the link, or the receiving side keeps compositing (and streaming) a
    /// stale picture while the UI reports the old quality as healthy.
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
        if self.current.take().is_some() {
            self.turns += 1;
        }
        self.handed_seq = None;
        self.held_until_us = 0;
        // Ends the session for any decoder that still holds a `PlayOut` (see the field comment).
        self.session = self.session.wrapping_add(1);
        self.publish_retained();
    }

    fn take_due(&mut self, nv12_only: bool) -> Option<VideoFrame> {
        self.take_at(self.now_us(), nv12_only)
    }

    /// How many waiting pictures the poll at `now` moves past; the last of them is shown.
    ///
    /// Not simply every picture that is due. Two PCs never run at exactly the same rate, so their
    /// ticks drift past each other, and while they are level the smallest unevenness puts two
    /// pictures into one poll and none into the next: one was thrown away, the other stayed up
    /// twice, several times a second for as long as it took the clocks to part. So a picture that
    /// became due only just now, together with the one before it, waits for the next poll. Once it
    /// would have waited more than half a frame the clocks are clear of each other, and the newest is
    /// shown as before: the rate that is too much is dropped one picture at a time, and nothing is
    /// ever later than that half frame.
    fn pictures_due(&mut self, now: u64) -> usize {
        let due = self
            .queue
            .iter()
            .take_while(|(due, ..)| *due <= now)
            .count();
        let period = self.stats.as_ref().map_or(16_667, |s| s.frame_period_us());
        // Both canvases ask in the same tick and must see the same picture: one that becomes due
        // between the two would be gone when the first asks again.
        if self.tick_us > 0 && now.saturating_sub(self.tick_us) < period / 8 {
            return 0;
        }
        self.tick_us = now;
        if now < self.held_until_us {
            return due.saturating_sub(1);
        }
        let half = period / 2;
        if due < 2 || now - self.queue[due - 1].0 >= half {
            return due;
        }
        self.held_until_us = now + half;
        due - 1
    }

    /// Moves on to the picture whose time has come, for a consumer that draws more than once per
    /// frame. The landscape and the vertical canvas each ask for the picture, some milliseconds apart.
    /// If asking moved on, a picture that became due in between was seen by one canvas only, and the
    /// other skipped it: 15 of 3,960 in a vertical recording on 2027-01-01, in bursts.
    pub(crate) fn next_turn(&mut self, now: u64) {
        self.turn_us = Some(now);
        self.move_on(now);
        self.publish_retained();
    }

    /// Changes exactly when the picture to show does. Not when one arrives: that one waits for its
    /// time, which may come on a tick where nothing arrives.
    pub(crate) fn turns(&self) -> u64 {
        self.turns
    }

    /// The consumer shows this source and only does not draw because nothing changed.
    pub(crate) fn watched(&mut self, now: u64) {
        if !self.idle(now) {
            self.last_take_us = Some(now);
        }
    }

    fn move_on(&mut self, now: u64) {
        let mut fresh = 0u32;
        for _ in 0..self.pictures_due(now) {
            let Some((_, frame, stamp)) = self.queue.pop_front() else {
                break;
            };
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
        if fresh > 0 {
            self.turns += 1;
        }
    }

    fn take_at(&mut self, now: u64, nv12_only: bool) -> Option<VideoFrame> {
        // A poll arriving after the idle window is a resume: the retained picture is shown now, so
        // its old due time must not be counted as hand-off age (it would report the whole idle gap
        // as latency and trip the soak's max hand-off gate).
        let resumed = self.idle(now);
        // The consumer is drawing this source (even when it gets nothing yet): this is what keeps
        // the ring and the decoders running (see `trim_idle`).
        self.last_take_us = Some(now);
        let has_turns = self
            .turn_us
            .is_some_and(|turn| now.saturating_sub(turn) < TURN_GONE_US);
        if !has_turns {
            self.move_on(now);
        }
        // The gauge is refreshed before the hand-off: the queue just shrank, `current` may have
        // changed, and no borrow of `current` is live yet here.
        self.publish_retained();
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

/// The receiving end of a Link connection.
pub struct LinkReceiver {
    pub stats: Arc<ReceiverStats>,
    timeline: Arc<Mutex<Timeline>>,
    /// The BGRA version of the newest NV12-only frame (see [`LinkReceiver::latest_frame`]), by the
    /// frame's buffer, so a CPU consumer polling every tick converts each picture once.
    bgra: Arc<Mutex<Option<(usize, VideoFrame)>>>,
    stop: Arc<AtomicBool>,
    stream: Arc<Mutex<Option<TcpStream>>>,
    /// JPEG decode output: `false` = BGRA (the default), `true` = NV12 planes for a consumer that
    /// takes them. Read per picture by the decode workers (see [`LinkReceiver::set_nv12_decode`]).
    nv12_decode: Arc<AtomicBool>,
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

/// Per-source-address handshake rate limit: at most [`HANDSHAKE_LIMIT`] **failed** handshakes per
/// address per [`HANDSHAKE_WINDOW`], tracking at most [`HANDSHAKE_MAX_IPS`] addresses.
///
/// This is the mechanism `docs/LINK_THREAT_MODEL.md` (L-6) and `docs/LINK_PROTOCOL_V4.md` promise
/// ("12 attempts per 10 s per IP, on top of the 8 concurrent handshake cap"), refined by
/// AUDIT-LINK-FULL L4: it counts **outcomes, not attempts**. A completed handshake proves the peer
/// is legitimate, so it must not spend the budget — otherwise a receiver reconnecting quickly (a
/// sender restart, a decoder watchdog, or the 250 ms retry window C10 proposes) locks itself out
/// with "too many pairing attempts" on a correct PIN. A wrong PIN is still throttled, because every
/// guess *fails*.
///
/// The accept loop that must consult it lives in `sender.rs`:
///
/// ```ignore
/// static HANDSHAKES: OnceLock<HandshakeLimiter> = OnceLock::new();
/// let limiter = HANDSHAKES.get_or_init(HandshakeLimiter::new);
/// if let Err(refused) = limiter.check(peer.ip()) {
///     log::warn!("Ferrous Link: {}", refused.message(peer.ip()));
///     let _ = sock.shutdown(Shutdown::Both);
///     continue;
/// }
/// // ... run the handshake ...
/// if handshake_failed { limiter.failed(peer.ip()); }
/// ```
///
/// A legitimate user who mistypes the PIN gets [`HandshakeRefusal::message`] (check the PIN, wait
/// the stated seconds) instead of the old behaviour: a silently dropped socket that surfaced as
/// "failed to fill whole buffer". The map is capped: past [`HANDSHAKE_MAX_IPS`] the longest-idle
/// address is evicted, so a flood from many addresses cannot make it grow (an evicted address may
/// get one extra window, which is the price of the bound).
pub struct HandshakeLimiter {
    inner: Mutex<HashMap<IpAddr, Attempts>>,
}

/// Failed handshakes from one address inside the current window.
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
    /// Creates an empty handshake rate limiter.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Whether `ip` may attempt a handshake now; `Err` while that address has failed too often in the
    /// current window. **Read-only**: a completed handshake costs nothing (L4).
    pub fn check(&self, ip: IpAddr) -> Result<(), HandshakeRefusal> {
        self.check_at(ip, Instant::now())
    }

    /// Records one **failed** handshake from `ip`. This is the only thing that spends the budget.
    pub fn failed(&self, ip: IpAddr) {
        self.failed_at(ip, Instant::now())
    }

    /// `check` with an explicit clock, so the window can be tested without sleeping.
    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), HandshakeRefusal> {
        let mut map = self.inner.lock();
        let Some(entry) = map.get_mut(&ip) else {
            return Ok(());
        };
        if now.saturating_duration_since(entry.window_start) >= HANDSHAKE_WINDOW {
            // The previous window is over: nothing has failed in this one yet.
            entry.window_start = now;
            entry.count = 0;
            entry.last = now;
            return Ok(());
        }
        entry.last = now;
        if entry.count >= HANDSHAKE_LIMIT {
            let elapsed = now.saturating_duration_since(entry.window_start);
            return Err(HandshakeRefusal {
                retry_after: HANDSHAKE_WINDOW.saturating_sub(elapsed),
            });
        }
        Ok(())
    }

    /// `failed` with an explicit clock. Creating an entry is what evicts the longest-idle address,
    /// so a peer that only ever succeeds never grows the map.
    fn failed_at(&self, ip: IpAddr, now: Instant) {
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
        entry.count = entry.count.saturating_add(1);
    }

    /// Addresses currently tracked (never above [`HANDSHAKE_MAX_IPS`]).
    pub fn tracked(&self) -> usize {
        self.inner.lock().len()
    }
}

/// The session ended because the transport stopped delivering data (not because the peer said
/// something wrong). C10: this is *transient* — retry at the fast step — while a PIN/version/bad-
/// picture error is permanent and must not be retried four times a second (it would bury the message
/// and spend the sender's handshake budget).
#[derive(Debug)]
struct TransportLost(Duration);

impl std::fmt::Display for TransportLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no data for {} ms", self.0.as_millis())
    }
}

impl std::error::Error for TransportLost {}

/// The decode orderer gave up on a missing picture (L16). Reconnecting is the recovery, so the retry
/// is transient.
#[derive(Debug)]
struct DecodeStalled;

impl std::fmt::Display for DecodeStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the decode orderer stalled")
    }
}

impl std::error::Error for DecodeStalled {}

/// A resumed lossless link never got the keyframe it asked for (C5(b)). Reconnecting is the recovery
/// (a fresh join forces one), so the retry is transient.
#[derive(Debug)]
struct KeyframeStalled;

impl std::fmt::Display for KeyframeStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no keyframe within {} ms of resuming from idle",
            KEY_WAIT_MAX.as_millis()
        )
    }
}

impl std::error::Error for KeyframeStalled {}

/// Whether a failed attempt is worth the fast retry step (C10).
///
/// Transient: the peer is absent, restarting or silent — refused/reset/aborted/EOF/broken pipe, a
/// read timeout, our own silence deadline, or the decode orderer giving up. Everything else is a
/// configuration, protocol or authentication failure (`"Gaming PC" needs a PIN`, a different build, a
/// picture size this PC cannot use): it will not fix itself in 250 ms, so those retries go straight
/// to the slow step and the useful message stays on screen.
fn is_transient_failure(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    if e.downcast_ref::<TransportLost>().is_some()
        || e.downcast_ref::<DecodeStalled>().is_some()
        || e.downcast_ref::<KeyframeStalled>().is_some()
    {
        return true;
    }
    match e.downcast_ref::<std::io::Error>() {
        Some(io) => matches!(
            io.kind(),
            ConnectionRefused
                | ConnectionReset
                | ConnectionAborted
                | NotConnected
                | BrokenPipe
                | UnexpectedEof
                | TimedOut
                | WouldBlock
        ),
        None => false,
    }
}

/// The attempt number that maps to the 2 s cap in `retry_delay`; a permanent failure starts there
/// so it is retried once every 2 s instead of four times a second.
const SLOW_ATTEMPT: u32 = 4;

/// IP addresses and DNS/computer names: letters, digits, '-' and '.'.
fn looks_like_host(t: &str) -> bool {
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// The retry step while a failure is young: a sender restart, a settings apply or a cable replug is
/// back within one of these, which is what makes the soak's 3 s reconnect bound easy (C10).
const FAST_RETRY: Duration = Duration::from_millis(250);
/// How long the fast step keeps applying after the first failure of an outage. Bounded so a
/// receiver pointed at a powered-off PC does not wake four times a second for ever, and so a wrong
/// PIN cannot spend the sender's per-IP handshake budget faster than the limiter expects.
const FAST_RETRY_WINDOW: Duration = Duration::from_secs(10);
/// The slowest retry. Never worse than the fixed 2 s the old code used.
const RETRY_CAP: Duration = Duration::from_secs(2);

/// When no message has arrived for this long the receiver reports [`LinkSession::Stalled`] and
/// `connected` false (C10). The sender answers a PING every second even on a static scene, so this
/// is one missed PING plus scheduling slack — long before the 3 s session deadline.
const STALL_AFTER: Duration = Duration::from_millis(1_500);
/// The session gives up (and reconnects) after this much silence. It used to be the *only* deadline,
/// which is why a dead socket could look connected for three seconds.
const SESSION_SILENCE: Duration = Duration::from_secs(3);

/// The delay before reconnect attempt number `attempt` (1 = the first retry after a failure).
///
/// `fast` is the first [`FAST_RETRY_WINDOW`] of an outage: a flat 250 ms. Afterwards the step doubles
/// from 250 ms to [`RETRY_CAP`] (250/500/1000/2000), so a dead peer costs at most one wake every 2 s.
/// `jitter_bp` is ±2 000 basis points (±20 %); the caller derives it so several receivers on one PC
/// (or two PCs) do not retry in lockstep. It is a parameter so the schedule itself is testable.
fn retry_delay(attempt: u32, fast: bool, jitter_bp: i32) -> Duration {
    let base = if fast {
        FAST_RETRY
    } else {
        let step = 1u32 << attempt.saturating_sub(1).min(3);
        (FAST_RETRY * step).min(RETRY_CAP)
    };
    let ms = base.as_millis() as i64;
    let jittered = ms + ms * i64::from(jitter_bp.clamp(-2_000, 2_000)) / 10_000;
    Duration::from_millis(jittered.max(25) as u64)
}

/// A deterministic pseudo-random ±20 % for `retry_delay`, from the clock and the attempt number.
fn jitter_bp(attempt: u32) -> i32 {
    let seed = protocol::now_us()
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(u64::from(attempt).wrapping_mul(2_654_435_761));
    ((seed >> 33) % 4_001) as i32 - 2_000
}

/// Sleeps up to `delay`, returning false if `stop` was set first (so a dropped receiver never waits
/// out a backoff).
fn wait_unless_stopped(delay: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
}

impl LinkReceiver {
    /// Starts a receiver for `target` with the given PIN.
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
        // JPEG decode output: BGRA (the default) or NV12 planes for a consumer that takes them. See
        // `LinkReceiver::set_nv12_decode`.
        let nv12_decode = Arc::new(AtomicBool::new(false));
        // The BGRA conversion cache: shared with the session so the idle edge can clear it. Dropping
        // the cache's `Arc` never touches a clone the consumer already holds.
        let bgra: Arc<Mutex<Option<(usize, VideoFrame)>>> = Arc::new(Mutex::new(None));
        let b2 = bgra.clone();
        let (t, p) = (target.to_string(), pin.to_string());
        let (s2, l2, st2, sm2) = (
            stats.clone(),
            timeline.clone(),
            stop.clone(),
            stream.clone(),
        );
        let n2 = nv12_decode.clone();
        let thread = thread::Builder::new()
            .name("link-receive".into())
            .spawn(move || {
                // Reconnect loop (C10). `last_ended`/`ever_connected` turn a bare retry into
                // observability; `first_failure` drives the fast-then-backoff schedule.
                // `native_dead` is the machine's verdict on the in-process decoder, kept across
                // sessions: a box with no usable video-decode device fails it identically every
                // reconnect, and re-walking that dead end (native eats the join, fails, hands
                // over, the session dies before a picture) is what kept the CI runner blind.
                let mut last_ended: Option<Instant> = None;
                let mut ever_connected = false;
                let mut first_failure: Option<Instant> = None;
                let mut failed_attempts: u32 = 0;
                let mut native_dead = false;
                while !st2.load(Ordering::Relaxed) {
                    let attempt_start = Instant::now();
                    let reconnect_from = if ever_connected { last_ended } else { None };
                    let mut transient = true;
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
                                &n2,
                                b2.clone(),
                                attempt_start,
                                reconnect_from,
                                &mut native_dead,
                            ) {
                                transient = is_transient_failure(&e);
                                *s2.error.lock() = Some(explain(&addr, &e));
                            }
                        }
                        None => {
                            transient = false;
                            *s2.error.lock() = Some(format!(
                                "Looking for \"{t}\" on the network… If it doesn't appear, type the sending PC's IP address \
                                 (ipconfig → IPv4 Address) and allow Ferrous through Windows Firewall on both PCs."
                            ))
                        }
                    }
                    // Did this attempt reach a message? Reading it before clearing the live state is
                    // what separates "the session died" from "the attempt never connected".
                    let had_message = s2.take_had_message();
                    s2.mark_disconnected();
                    if had_message {
                        ever_connected = true;
                        last_ended = Some(Instant::now());
                        first_failure = None;
                        failed_attempts = 0;
                        if !st2.load(Ordering::Relaxed) {
                            s2.unexpected_disconnects.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        // A refused connection, a wrong PIN, a sender that is still down: keep the
                        // fast window's start so the schedule stays deterministic per outage.
                        first_failure.get_or_insert_with(Instant::now);
                        failed_attempts = failed_attempts.saturating_add(1);
                    }
                    if !transient {
                        // A wrong PIN, a different build, an unusable picture size: retrying it
                        // every 250 ms only buries the message and spends the sender's handshake
                        // budget. Start at the 2 s cap instead.
                        failed_attempts = failed_attempts.max(SLOW_ATTEMPT);
                    }
                    let fast = transient
                        && first_failure.is_some_and(|t| t.elapsed() < FAST_RETRY_WINDOW);
                    let delay = retry_delay(failed_attempts, fast, jitter_bp(failed_attempts));
                    s2.begin_retry_wait(ever_connected, delay);
                    if !wait_unless_stopped(delay, &st2) {
                        break;
                    }
                }
                s2.set_state(LinkSession::Stopped);
            })
            .expect("spawn link receiver");
        registry()
            .lock()
            .push((target.to_string(), Arc::downgrade(&stats)));
        Self {
            stats,
            timeline,
            bgra,
            stop,
            stream,
            nv12_decode,
            thread: Some(thread),
        }
    }

    /// Decode this link's JPEG pictures to **NV12 planes** instead of BGRA (default off).
    ///
    /// Choose this only if the consumer takes NV12 — [`LinkReceiver::latest_nv12_frame`], i.e. the
    /// GPU compositor. It saves libjpeg-turbo's chroma upsampling and colour conversion (12–17 % of
    /// the decode at 1080p, measured) and makes each held picture 3.1 MB instead of 8.3 MB at 1080p.
    ///
    /// **The planes are JPEG's own YCbCr — BT.601 full range, marked [`VideoFrame::nv12_jfif`]** — not
    /// the BT.709 limited range of the video codecs that the compositor's NV12 ingest and
    /// `ferrous_core::nv12_to_bgra` implement. So a consumer must convert with the JFIF matrix; until
    /// the renderer has a JFIF input mode, a NV12-decoded picture must not reach
    /// [`LinkReceiver::latest_frame`] (it refuses one rather than show the wrong colour). It takes
    /// effect on the next picture, without a reconnect, and covers a lossless/Stream link's pictures
    /// not at all (only JPEG has a choice of output).
    pub fn set_nv12_decode(&self, on: bool) {
        self.nv12_decode.store(on, Ordering::Relaxed);
    }

    /// Whether JPEG pictures are decoded to NV12 planes (see [`LinkReceiver::set_nv12_decode`]).
    pub fn nv12_decode(&self) -> bool {
        self.nv12_decode.load(Ordering::Relaxed)
    }

    /// A frame of the consumer begins: the picture to show in it is settled, however often and by
    /// however many canvases it is then asked for. Without this call every ask may move on.
    pub fn next_turn(&self) {
        let mut timeline = self.timeline.lock();
        let now = timeline.now_us();
        timeline.next_turn(now);
    }

    /// A count that changes exactly when the picture to show does.
    pub fn turns(&self) -> u64 {
        self.timeline.lock().turns()
    }

    /// The picture is on screen and is not asked for only because it has not changed. Keeps the
    /// decoder going, as asking does.
    pub fn watched(&self) {
        let mut timeline = self.timeline.lock();
        let now = timeline.now_us();
        timeline.watched(now);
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
        if f.nv12_jfif {
            // JPEG's own YCbCr, from `set_nv12_decode`: `to_bgra` is BT.709, so converting it here
            // would show the wrong colour. Those planes belong to a consumer that takes NV12.
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                log::warn!(
                    "a Link picture decoded to JFIF NV12 was asked for as BGRA; set \
                     `set_nv12_decode` only on a receiver whose consumer takes `latest_nv12_frame`"
                );
            });
            return None;
        }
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

/// The system-memory bytes one picture keeps alive: BGRA pixels, NV12 planes, or 0 for a picture
/// that only exists as a shared GPU texture (that memory is counted by the GPU budget, not here).
fn frame_bytes(f: &VideoFrame) -> u64 {
    let mut n = f.data.len() as u64;
    if let Some(nv12) = &f.nv12 {
        n += nv12.len() as u64;
    }
    if let Some(nv12) = &f.src_nv12 {
        n += nv12.len() as u64;
    }
    n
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

/// The audio arrival-jitter window (AUDIT-LINK-FULL §14.14): for each chunk after the first, the
/// deviation of its arrival spacing from its sender-timestamp spacing, in µs. A *constant* transit
/// (a fixed offset, or one machine's clock ahead of the other's) contributes nothing — it cancels
/// between two chunks, exactly like `quality.rs` does for video. Sample count is a power of two so
/// the ring index is a mask.
struct AudioJitter {
    last: Option<(u64, u64)>,
    ring: [u64; AUDIO_JITTER_WINDOW],
    head: u64,
}

impl Default for AudioJitter {
    fn default() -> Self {
        Self {
            last: None,
            ring: [0; AUDIO_JITTER_WINDOW],
            head: 0,
        }
    }
}

impl AudioJitter {
    /// One chunk: its sender timestamp and its local arrival. Returns the absolute deviation in µs,
    /// or `None` for the first chunk / a chunk without a timestamp.
    fn record(&mut self, ts_us: u64, arrived_us: u64) -> Option<u64> {
        if ts_us == 0 {
            return None;
        }
        let previous = self.last.replace((ts_us, arrived_us));
        let (prev_ts, prev_arrived) = previous?;
        let ts_gap = ts_us.saturating_sub(prev_ts);
        if ts_gap == 0 {
            return None;
        }
        let arrival_gap = arrived_us.saturating_sub(prev_arrived);
        let deviation = arrival_gap.abs_diff(ts_gap);
        self.ring[(self.head as usize) & (AUDIO_JITTER_WINDOW - 1)] = deviation;
        self.head += 1;
        Some(deviation)
    }

    /// p95 of the deviations in the window, µs, or `None` before two chunks.
    fn p95_us(&self) -> Option<u64> {
        let n = self.head.min(AUDIO_JITTER_WINDOW as u64) as usize;
        if n == 0 {
            return None;
        }
        let mut samples = [0u64; AUDIO_JITTER_WINDOW];
        samples[..n].copy_from_slice(&self.ring[..n]);
        let samples = &mut samples[..n];
        samples.sort_unstable();
        Some(samples[((n as f64 * 0.95) as usize).min(n - 1)])
    }
}

struct AudioQueue {
    chunks: VecDeque<AudioChunk>,
    samples: usize,
    /// Arrival jitter of the last [`AUDIO_JITTER_WINDOW`] chunks, and the extra hold it needs.
    jitter: AudioJitter,
    /// Extra hold on top of the pacer's mapping, µs: the audio-specific jitter buffer.
    hold_us: u64,
    /// When the hold was last re-derived (the queue's own µs clock).
    last_adapt_us: u64,
    /// The depth (span, ms) and time the drift window started from, if one is open.
    drift_base: Option<(u64, u32)>,
}

/// Buffered audio must never cost more than this much wall time: the video pacer's delay tops out
/// at 150 ms, so 400 ms leaves room for it plus one network burst while still bounding the latency a
/// late-starting link can accumulate.
const AUDIO_QUEUE_MAX_SPAN_US: u64 = 400_000;
/// Absolute cap: 64 000 interleaved samples = 32 000 stereo frames ≈ 0.67 s at 48 kHz. Catches the
/// case where every chunk was clamped to "play now" (a stall) and so contributes no span.
const AUDIO_QUEUE_MAX_SAMPLES: usize = 64_000;
/// The most audio handed to the sink in **one** call, in interleaved samples: 60 ms of 48 kHz stereo.
///
/// AUDIT-LINK-FULL L6: the mixer this feeds keeps at most 60 ms queued per channel and silently
/// discards the excess (`ferrous-audio`, `MixPass::max_queue`). Handing it a 300 ms post-stall batch
/// therefore lost ~240 ms with `audio_chunks_dropped == 0` — an audible gap no counter explained.
/// The release loop now trims the batch itself and counts what it cut.
const AUDIO_BATCH_MAX_SAMPLES: usize = 48_000 * 2 * 60 / 1000;
/// The same bound as wall time, for chunks whose due times are spread out.
const AUDIO_BATCH_MAX_SPAN_US: u64 = 60_000;
/// How long the release thread sleeps when the queue is empty or the head is far away. Sets the
/// worst case for stopping the thread (one tick).
const AUDIO_TICK: Duration = Duration::from_millis(20);

// --- The audio jitter buffer (AUDIT-LINK-FULL §14.14) -------------------------------------------
//
// Audio is scheduled on the same sender→local mapping as video (`ts + base + pacer delay`), so on a
// clean link it rides the picture and adds nothing. That mapping is sized for *video* decode
// lateness; an audio message delayed by a retransmit that did not delay a video frame arrives after
// its due time, plays "now", and the next one can leave a hole. So the buffer adds a **minimum**
// hold sized from the measured audio arrival jitter, capped so A/V sync cannot be traded away:
//
//   extra = clamp(jitter_p95 + SLACK - video_delay, 0, MAX)
//
// On loopback (jitter ≈ 1 ms, video delay ≈ 17 ms) extra is 0: the numbers stay comparable with
// every earlier run. On a jittery link it grows to absorb the spread, and never more than MAX.

/// The most extra hold the buffer may add, µs. 50 ms is inside the usual ±80 ms lip-sync tolerance
/// and about three 60 Hz frames; beyond that a hole would be replaced by a visible desync.
const AUDIO_HOLD_MAX_US: u64 = 50_000;
/// Headroom above the measured p95 before the buffer holds it (the worst case is p95, not the max).
const AUDIO_JITTER_SLACK_US: u64 = 5_000;
/// Samples in the jitter window: 256 chunks ≈ 2.6 s at the engine's 10 ms audio chunks.
const AUDIO_JITTER_WINDOW: usize = 256;
/// How often the hold is re-derived from the jitter window.
const AUDIO_ADAPT_US: u64 = 1_000_000;
/// Lowering the hold is capped at this per tick; raising it is immediate (the ring's rule).
const AUDIO_HOLD_STEP_DOWN_US: u64 = 5_000;
/// A sink starved for longer than this is an underrun: two 10 ms chunks plus slack. Below it the
/// mixer's own queue covers the gap, which is why the threshold is not one chunk.
const AUDIO_UNDERRUN_AFTER_US: u64 = 30_000;
/// The window the queue-depth slope is measured over before a drift estimate is published. One
/// minute: the depth is a noisy gauge (0-40 ms of span on a healthy link), so a shorter window would
/// report noise as drift. The 30-minute pair run is the measurement that matters.
const AUDIO_DRIFT_WINDOW_US: u64 = 60_000_000;

/// The extra hold the audio buffer adds on top of the video pacer's delay:
/// `clamp(jitter_p95 + AUDIO_JITTER_SLACK_US - video_delay, 0, AUDIO_HOLD_MAX_US)`.
///
/// A permanent offset does not appear here: it is a constant transit, absorbed by the pacer's
/// sliding-minimum `base`, exactly like a clock difference. Only the *spread* is buffered.
fn audio_hold_for(jitter_p95_us: u64, video_delay_us: u64) -> u64 {
    jitter_p95_us
        .saturating_add(AUDIO_JITTER_SLACK_US)
        .saturating_sub(video_delay_us)
        .min(AUDIO_HOLD_MAX_US)
}

/// Hysteresis for the hold: raise at once, lower by at most [`AUDIO_HOLD_STEP_DOWN_US`] per tick,
/// with a dead band of the same size so a jitter estimate hovering on a boundary cannot make the
/// audio buffer breathe. Same shape as the ring's `timeline_cap_step`.
fn audio_hold_step(current: u64, target: u64) -> u64 {
    if target > current {
        target
    } else if target + AUDIO_HOLD_STEP_DOWN_US < current {
        current - AUDIO_HOLD_STEP_DOWN_US
    } else {
        current
    }
}

/// When a chunk is due, on the local presentation clock: the sender timestamp mapped through the
/// pacer (`base + delay`) plus this buffer's extra hold. Split out so the A/V arithmetic is a pure
/// function of the same numbers the wire and the pacer use.
fn audio_due_us(ts_us: u64, base_us: i64, video_delay_us: i64, extra_hold_us: u64) -> u64 {
    (ts_us as i64)
        .saturating_add(base_us)
        .saturating_add(video_delay_us)
        .saturating_add(extra_hold_us as i64)
        .max(0) as u64
}

/// Clock drift between the two ends, from how far the audio queue moved over a run: positive means
/// the queue grew (this end consumes slower than the sender produces). `queue_delta_us` is
/// `end - start` of the queue's span, `elapsed_us` the wall time between the two samples.
fn drift_ppm(queue_delta_us: i64, elapsed_us: u64) -> f64 {
    if elapsed_us == 0 {
        return 0.0;
    }
    queue_delta_us as f64 / elapsed_us as f64 * 1_000_000.0
}

/// How long `ppm` of drift takes to consume a queue budget. `None` for zero drift (the queue does
/// not move), so a report can say "never" instead of dividing by zero. Used by the drift test and
/// quoted in the audit; the receiver publishes the ppm itself (`audio_drift_ppm`).
#[cfg(test)]
fn time_to_fill(ppm: f64, budget_us: u64) -> Option<Duration> {
    if ppm <= 0.0 {
        return None;
    }
    let secs = budget_us as f64 / ppm;
    Some(Duration::from_secs_f64(secs))
}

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
///
/// The batch handed to the sink is capped at [`AUDIO_BATCH_MAX_SAMPLES`] (60 ms) because that is all
/// the mixer can hold; anything older is cut here and counted ([`ReceiverStats::audio_samples_cut`]),
/// so a post-stall gap is attributable instead of silent (L6).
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
    /// When the last sink call's audio **ends** on this clock (µs): the anchor for underruns.
    last_play_end_us: AtomicU64,
    /// When the current underrun started (0 = not in one), so it is counted once per gap.
    underrun_since_us: AtomicU64,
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
                jitter: AudioJitter::default(),
                hold_us: 0,
                last_adapt_us: 0,
                drift_base: None,
            }),
            ready: Condvar::new(),
            sink,
            clock,
            pace,
            period_us: 1_000_000 / u64::from(fps.max(1)),
            stats,
            last_play_end_us: AtomicU64::new(0),
            underrun_since_us: AtomicU64::new(0),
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
            // No delay thread: the chunk still counts, it just plays on arrival.
            self.line
                .stats
                .audio_chunks_received
                .fetch_add(1, Ordering::Relaxed);
            (self.line.sink)(&samples);
            return;
        }
        let now = self.line.clock.now_us();
        let ts = p
            .get(..8)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_be_bytes)
            .filter(|t| *t != 0);
        self.line
            .stats
            .audio_chunks_received
            .fetch_add(1, Ordering::Relaxed);
        let mut q = self.line.queue.lock();
        // §14.14: measure the arrival jitter and re-derive the buffer's extra hold once a second.
        if let Some(ts) = ts {
            q.jitter.record(ts, arrived_us);
        }
        if now.saturating_sub(q.last_adapt_us) >= AUDIO_ADAPT_US {
            q.last_adapt_us = now;
            if let Some(p95) = q.jitter.p95_us() {
                let video_delay = self.line.pace.delay_us.load(Ordering::Relaxed).max(0) as u64;
                let target = audio_hold_for(p95, video_delay);
                q.hold_us = audio_hold_step(q.hold_us, target);
                self.line
                    .stats
                    .audio_hold_ms
                    .store((q.hold_us / 1000) as u32, Ordering::Relaxed);
                self.line
                    .stats
                    .audio_jitter_ms
                    .store((p95 / 1000) as u32, Ordering::Relaxed);
            }
        }
        let due_us = match ts {
            Some(ts) => {
                let base = self.line.pace.base_us.load(Ordering::Relaxed);
                if base == PACE_UNKNOWN {
                    // No video frame has reached the pacer yet (the first burst of a session) or the
                    // hardware stream owns the picture clock: keep one frame of hold, which is the
                    // video side's minimum, instead of playing ahead of it.
                    arrived_us
                        .saturating_add(self.line.period_us)
                        .saturating_add(q.hold_us)
                } else {
                    let delay = self.line.pace.delay_us.load(Ordering::Relaxed);
                    // The same mapping the picture uses, plus this buffer's extra hold. A chunk whose
                    // time has already passed plays now (a shorter hold, counted as late).
                    audio_due_us(ts, base, delay, q.hold_us).max(now)
                }
            }
            None => arrived_us
                .saturating_add(self.line.period_us)
                .saturating_add(q.hold_us),
        };
        if due_us <= now {
            self.line
                .stats
                .audio_late_chunks
                .fetch_add(1, Ordering::Relaxed);
        }
        // The published base is the *minimum* transit, so a legitimate due is never more than the
        // pacer's delay plus this buffer's hold after `now`. Anything this far out is a corrupt
        // timestamp or a clock step the pacer has not re-anchored yet: drop it rather than park the
        // queue behind it (and rather than play it at an unrelated moment).
        if due_us > now.saturating_add(AUDIO_QUEUE_MAX_SPAN_US) {
            self.line
                .stats
                .audio_chunks_dropped
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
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
        // The depth a soak plots over time: the *duration of audio queued* (interleaved samples at
        // 48 kHz stereo = 96 per ms), which is non-zero for a single 20 ms chunk. Drift shows up here.
        {
            let depth_ms = (q.samples as u64 / 96) as u32;
            self.line
                .stats
                .audio_buffer_ms
                .store(depth_ms, Ordering::Relaxed);
            // §14.14: clock drift, from how far the depth moved over the window. Positive = the
            // queue grew (this end consumes slower than the sender produces).
            match q.drift_base {
                Some((base_us, base_ms))
                    if now.saturating_sub(base_us) >= AUDIO_DRIFT_WINDOW_US =>
                {
                    let ppm = drift_ppm(
                        (i64::from(depth_ms) - i64::from(base_ms)) * 1000,
                        now.saturating_sub(base_us),
                    );
                    self.line
                        .stats
                        .audio_drift_ppm
                        .store(ppm.round() as i32, Ordering::Relaxed);
                    q.drift_base = Some((now, depth_ms));
                }
                None => q.drift_base = Some((now, depth_ms)),
                _ => {}
            }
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

/// The audio release loop: play the newest run of due chunks the sink can take in one call, count
/// whatever had to be cut, otherwise wait for the head's due time (or one tick, so `stop` is seen).
///
/// The batch is capped at [`AUDIO_BATCH_MAX_SAMPLES`] / [`AUDIO_BATCH_MAX_SPAN_US`]: after a stall
/// every queued chunk is "due now", and handing all of them to the mixer would make it discard the
/// excess silently (L6). Cutting here keeps the loss visible in `audio_samples_cut`.
fn run_audio(line: Arc<AudioLine>, stop: Arc<AtomicBool>) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let now = line.clock.now_us();
        let mut q = line.queue.lock();
        match q.chunks.front().map(|c| c.due_us) {
            None => {
                open_underrun(&line, now);
                line.ready.wait_for(&mut q, AUDIO_TICK);
            }
            Some(due) if due <= now => {
                // Take every due chunk off the queue, then decide what the sink may have.
                let mut due_now: Vec<AudioChunk> = Vec::new();
                while let Some(c) = q.chunks.front() {
                    if c.due_us > now {
                        break;
                    }
                    let c = q.chunks.pop_front().expect("front exists");
                    q.samples -= c.samples.len();
                    due_now.push(c);
                }
                // The depth the soak plots: the audio still queued after this release, as its
                // duration (interleaved samples at 48 kHz stereo = 96 per ms).
                line.stats
                    .audio_buffer_ms
                    .store((q.samples as u64 / 96) as u32, Ordering::Relaxed);
                drop(q);
                let cut = trim_batch(&mut due_now);
                if cut.0 > 0 {
                    line.stats
                        .audio_chunks_dropped
                        .fetch_add(cut.0, Ordering::Relaxed);
                    line.stats
                        .audio_samples_cut
                        .fetch_add(cut.1, Ordering::Relaxed);
                }
                if due_now.is_empty() {
                    continue;
                }
                let total: usize = due_now.iter().map(|c| c.samples.len()).sum();
                let chunks_played = due_now.len() as u64;
                // Release lateness against the first chunk actually played (the batch was trimmed).
                let first_due = due_now.first().map_or(now, |c| c.due_us);
                line.stats.audio_late_play_ms.store(
                    ((now.saturating_sub(first_due)) / 1000).min(u64::from(u32::MAX)) as u32,
                    Ordering::Relaxed,
                );
                let mut out: Vec<f32> = Vec::with_capacity(total);
                for c in due_now {
                    out.extend_from_slice(&c.samples);
                }
                if !out.is_empty() {
                    (line.sink)(&out);
                    line.stats
                        .audio_chunks_played
                        .fetch_add(chunks_played, Ordering::Relaxed);
                    // When this call's audio ends on the local clock: the anchor underruns are
                    // measured from (interleaved samples at 48 kHz → 20.833 µs per sample).
                    let played_us = (out.len() as u64).saturating_mul(1_000_000) / 96_000;
                    line.last_play_end_us
                        .store(now.saturating_add(played_us), Ordering::Relaxed);
                    // Audio is flowing again: close an open underrun and add its length.
                    let since = line.underrun_since_us.swap(0, Ordering::Relaxed);
                    if since > 0 {
                        line.stats
                            .audio_silence_ms
                            .fetch_add(now.saturating_sub(since) / 1000, Ordering::Relaxed);
                    }
                }
            }
            Some(due) => {
                open_underrun(&line, now);
                let wait = Duration::from_micros(due - now).min(AUDIO_TICK);
                line.ready.wait_for(&mut q, wait);
            }
        }
    }
}

/// Counts an underrun the first time the sink has been starved for longer than
/// `AUDIO_UNDERRUN_AFTER_US`, and remembers when the silence began so its length is added when the
/// next call plays.
///
/// **The underrun policy is deliberate: silence, counted.** Nothing is repeated and nothing is
/// stretched: a repeated sample is a DC step (a click) and a hold is a tone, while the mixer's own
/// 60 ms queue covers anything shorter than `AUDIO_UNDERRUN_AFTER_US`. The next chunk is scheduled
/// on the same absolute clock, so the audio resumes in sync; the gap is reported here instead of
/// being silent in both senses.
fn open_underrun(line: &Arc<AudioLine>, now: u64) {
    let last_end = line.last_play_end_us.load(Ordering::Relaxed);
    if last_end == 0 || now <= last_end.saturating_add(AUDIO_UNDERRUN_AFTER_US) {
        return;
    }
    if line
        .underrun_since_us
        .compare_exchange(0, last_end, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        line.stats.audio_underruns.fetch_add(1, Ordering::Relaxed);
    }
}

/// Drops the oldest chunks of a due batch until the rest fits what the sink can hold in one call.
/// Returns `(chunks cut, interleaved samples cut)`.
fn trim_batch(due: &mut Vec<AudioChunk>) -> (u64, u64) {
    let mut samples: usize = due.iter().map(|c| c.samples.len()).sum();
    let mut chunks = 0u64;
    let mut samples_cut = 0u64;
    // Keep at least the newest chunk even if it alone is over the cap (a hostile/huge message is
    // already bounded by MAX_MESSAGE; dropping everything would play nothing at all).
    while due.len() > 1 {
        let span = due
            .last()
            .expect("non-empty")
            .due_us
            .saturating_sub(due[0].due_us);
        if samples <= AUDIO_BATCH_MAX_SAMPLES && span <= AUDIO_BATCH_MAX_SPAN_US {
            break;
        }
        let old = due.remove(0);
        samples -= old.samples.len();
        chunks += 1;
        samples_cut += old.samples.len() as u64;
    }
    (chunks, samples_cut)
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
        hwaccel: bool,
    ) -> anyhow::Result<Self> {
        let (w, h) = ((w & !1).max(2), (h & !1).max(2));
        anyhow::ensure!(
            codec::frame_bytes(w, h).is_some(),
            "unusable picture size {w}x{h}"
        );
        let mut command = ferrous_encode::ffmpeg::command(ffmpeg);
        // Deliberately no `-fflags nobuffer`: on a pipe input it stops the mpegts demuxer
        // emitting frames at all — measured with FFmpeg 9.0.2 (gyan.dev): the same
        // clean-start stream decodes 30/30 frames from a file and 0 from `pipe:0` with
        // `nobuffer`, and 30/30 from `pipe:0` without it (pipe held open or at EOF, with or
        // without the small probe below). The software decode path showed no picture for
        // that reason alone on such a machine, keyframe join or not. Latency comes from the
        // probe settings, which the demuxer honours on its own.
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-flags",
            "low_delay",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
        ]);
        if hwaccel {
            // The stream starts on PAT + PMT + keyframe, so the parameters are in the first few
            // packets; waiting to fill a bigger probe would stall a quiet scene for seconds.
            //
            // A machine whose D3D11 device has no video-decode interface (the CI runner:
            // `d3d11va` init returns E_NOINTERFACE) cannot take this and shows no picture at all;
            // the receiver's watchdog restarts the decoder with `hwaccel = false` in that case.
            command.args(["-hwaccel", "auto"]);
        }
        let mut child = command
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
                // L17: the FFmpeg-fed hardware decode is decode work too (default below-normal;
                // `FERROUS_LINK_DECODE_PRIORITY=normal` turns it off).
                apply_decode_priority();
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
/// How long the session will wait for the lossless worker to take a picture before it gives up and
/// reconnects. The lossless send is the one place the session thread blocks on a worker, and a
/// channel send cannot be woken by shutting the socket: a wedged worker would park the session (and
/// with it `LinkReceiver::drop`) forever. Same 5 s as the hardware-stream give-up and the silence
/// watchdog; a worker that is merely busy takes a picture well inside it.
const LOSSLESS_JOB_GIVE_UP: Duration = Duration::from_secs(5);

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
    /// Whether FFmpeg was started with `-hwaccel auto`. A hardware decoder on a machine without a
    /// usable video-decode interface shows nothing; the session watchdog restarts it in software.
    hwaccel: bool,
}

/// The decoder stage a session switches to when the current one cannot show a picture.
enum Handover {
    /// FFmpeg with `-hwaccel auto` (the hardware decoder it prefers, if the machine has one).
    Ffmpeg,
    /// FFmpeg in software: the machine has no usable video-decode interface.
    Software,
}

/// Which stage comes after a decoder stopped consuming chunks (its process died and the pipe
/// broke, or it refused one for [`STREAM_WRITE_GIVE_UP`]). `None`: the software decoder itself
/// failed — the session ends and reconnects. Pure, so the decision table is testable without a
/// machine that lacks a decode device.
fn handover_after_death(native: bool, hwaccel: bool) -> Option<Handover> {
    match (native, hwaccel) {
        (true, _) => Some(Handover::Ffmpeg),
        (false, true) => Some(Handover::Software),
        (false, false) => None,
    }
}

impl StreamSink {
    fn native(
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
        idle: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let decoder = native::NativeDecoder::start(w, h, fps, timeline, stats, idle)?;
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
            hwaccel: false,
        })
    }

    fn ffmpeg(
        ffmpeg: &std::path::Path,
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
        hwaccel: bool,
    ) -> anyhow::Result<Self> {
        let decoder = StreamDecoder::start(ffmpeg, w, h, fps, timeline, stats, hwaccel)?;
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
            hwaccel,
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

/// How long the presenter waits for a missing sequence number before it concludes the decode that
/// should have produced it is never coming (L16). A 1080p JPEG decode p99 is ~14 ms and the deepest
/// queue in front of the workers is a few pictures, so 1 s is unambiguous: it means a worker died
/// (panic, allocation failure on a large keyframe) or a decoder wedged.
const ORDERER_STALL: Duration = Duration::from_secs(1);
/// How often the presenter wakes while no decode completes, so a stall is noticed without traffic.
const ORDERER_TICK: Duration = Duration::from_millis(100);
/// HUNT-LOGGING #8: the decode orderer's stall line is logged once per window, not per stall —
/// every stall is still counted (`orderer_stalls`, `orderer_stall_ms`), and the line carries the
/// cumulative count, so a suppressed line loses no evidence. The first stall logs immediately; a
/// persistently missing JPEG picture would otherwise write one line per [`ORDERER_STALL`].
const ORDERER_STALL_WARN: Duration = Duration::from_secs(5);

/// Puts decoded pictures back in sequence order, and gives up on a sequence that never arrives.
///
/// AUDIT-LINK-FULL L16: the orderer used to wait for ever for `next`, so a single lost sequence
/// number froze the picture while the socket kept running and `connected` stayed true. It now
/// notices the gap after [`ORDERER_STALL`], counts it, and the presenter either skips ahead (JPEG,
/// whose pictures are independent) or ends the session for a fresh keyframe (lossless, where a
/// skipped delta corrupts the chain).
struct Orderer {
    pending: std::collections::BTreeMap<u64, Decoded>,
    next: u64,
    last_advance: Instant,
    stalls: u64,
}

impl Orderer {
    fn new() -> Self {
        Self {
            pending: Default::default(),
            next: 0,
            last_advance: Instant::now(),
            stalls: 0,
        }
    }

    /// Inserts one decoded picture and returns every picture that is now in order.
    fn push(&mut self, d: Decoded) -> Vec<Decoded> {
        self.pending.insert(d.seq, d);
        self.drain()
    }

    /// Every picture that can be handed on right now, in sequence order.
    fn drain(&mut self) -> Vec<Decoded> {
        let mut out = Vec::new();
        while let Some(d) = self.pending.remove(&self.next) {
            self.next += 1;
            out.push(d);
        }
        if !out.is_empty() {
            self.last_advance = Instant::now();
        }
        out
    }

    /// How long `next` has been missing while newer pictures wait, once that is a stall.
    fn stalled_for(&self, now: Instant) -> Option<Duration> {
        let waited = now.saturating_duration_since(self.last_advance);
        (!self.pending.is_empty() && waited >= ORDERER_STALL).then_some(waited)
    }

    /// Gives up on the missing sequence number(s) and continues from the oldest waiting picture.
    /// Returns how many sequence numbers were skipped and how many stalls this orderer has counted.
    fn skip_ahead(&mut self) -> (u64, u64) {
        let Some(&first) = self.pending.keys().next() else {
            return (0, self.stalls);
        };
        let skipped = first.saturating_sub(self.next);
        self.next = first;
        self.stalls += 1;
        self.last_advance = Instant::now();
        (skipped, self.stalls)
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.pending.len()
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

/// How Link schedules its CPU-heavy **worker** threads (AUDIT-LINK-FULL L17).
///
/// This is thread priority, not process priority: `SetThreadPriority` on the calling worker, so only
/// the Link's own decode/presenter threads move - the engine's render and compose threads and the
/// user's game keep their own priority. The trade is the one the sender already made for its encode
/// workers: *a late picture is a dropped frame on the display; a starved game is a stutter the user
/// feels*.
///
/// **The default is below-normal** (owner decision 2026-12-08, §14.13). On the product's own pair the
/// receiver **is** the encoder host (the 3900X also runs the game and the NVENC feed), and the
/// sender already backgrounds every encode worker - the receive side was the one half still asking
/// for the same cores at normal priority. Under contention, giving way is the right way round: the
/// worst case is a picture that arrives a millisecond later on a 16.7 ms tick, in exchange for the
/// game and the encoder keeping theirs, which is where a hiccup is visible to the user.
///
/// **The switch turns it off.** `FERROUS_LINK_DECODE_PRIORITY=normal` (or `0`, or `off`) keeps the
/// workers at their inherited priority. Any other value - and the variable being unset - leaves the
/// default, below-normal, so a typo cannot silently change the policy.
///
/// What it costs when the receiver is the **only** workload: nothing in principle. Thread priority is
/// a tie-breaker between runnable threads; with no competitor for a core it does not change how much
/// CPU a thread gets. What it would look like if the trade were wrong: a picture that misses its due
/// time exactly when something else on this PC is busy - visible as `handoff_ms_p95` and
/// `frames_dropped` rising with this on and not with it off, on the same link.
///
/// What loopback **cannot** tell you: the gain. There the decode workers and the competitor (the
/// sender's encoders, this process) share the same cores, so lowering the workers starves the run
/// itself and any p95 movement is an artefact. The pair run with the game/encoder live is the
/// evidence; no speed-up is claimed here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerPriority {
    Normal,
    BelowNormal,
}

impl WorkerPriority {
    const fn as_u8(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::BelowNormal => 1,
        }
    }

    const fn from_u8(v: u8) -> Self {
        if v == 1 {
            Self::BelowNormal
        } else {
            Self::Normal
        }
    }
}

/// `FERROUS_LINK_DECODE_PRIORITY` parsed once. `u8::MAX` = not read yet.
static DECODE_PRIORITY: AtomicU8 = AtomicU8::new(u8::MAX);

/// The policy from the environment value (`None` when unset): the **default is below-normal**;
/// `normal`, `0` or `off` turns it off; anything else keeps the default. Split out so it is testable
/// without touching the process environment.
fn priority_from(value: Option<&str>) -> WorkerPriority {
    match value.map(str::trim) {
        Some(v)
            if v.eq_ignore_ascii_case("normal") || v == "0" || v.eq_ignore_ascii_case("off") =>
        {
            WorkerPriority::Normal
        }
        _ => WorkerPriority::BelowNormal,
    }
}

fn decode_priority() -> WorkerPriority {
    let cached = DECODE_PRIORITY.load(Ordering::Relaxed);
    if cached != u8::MAX {
        return WorkerPriority::from_u8(cached);
    }
    let p = priority_from(
        std::env::var("FERROUS_LINK_DECODE_PRIORITY")
            .ok()
            .as_deref(),
    );
    DECODE_PRIORITY.store(p.as_u8(), Ordering::Relaxed);
    p
}

/// Applies the decode/presenter priority to the **calling** thread. Call it at the top of each Link
/// decode worker and of the presenter/orderer; never on the socket thread or `link-audio`.
pub(crate) fn apply_decode_priority() {
    if decode_priority() == WorkerPriority::BelowNormal {
        ferrous_core::cpu::background_thread_priority();
    }
}

#[cfg(test)]
fn force_decode_priority(p: WorkerPriority) -> WorkerPriority {
    let previous = WorkerPriority::from_u8(DECODE_PRIORITY.load(Ordering::Relaxed));
    DECODE_PRIORITY.store(p.as_u8(), Ordering::Relaxed);
    previous
}

/// The recycle channel for record bodies: the reader takes one, the decode worker gives it back.
///
/// A picture body is hundreds of KB (a 4K lossless one is tens of MB), so one allocation per record
/// was the last per-frame allocation on the receive path (C11). Buffers are **moved**, never shared:
/// a body is either in this pool, being read into, or owned by a decode job — never two of those at
/// once, which is why no `Arc` is needed and a queued job's bytes stay valid while the reader moves
/// on to the next record.
struct BodyPool {
    free: crossbeam_channel::Sender<Vec<u8>>,
    returned: crossbeam_channel::Receiver<Vec<u8>>,
}

impl BodyPool {
    fn new() -> Self {
        let (free, returned) = crossbeam_channel::unbounded();
        Self { free, returned }
    }

    /// A buffer a decoder has finished with; `None` when none is free (the caller allocates).
    fn take(&self) -> Option<Vec<u8>> {
        self.returned.try_recv().ok()
    }

    /// Give a consumed body back. Never blocks (unbounded) and never fails fatally: if the reader is
    /// gone the buffer is simply dropped with the session.
    fn give(&self, body: Vec<u8>) {
        let _ = self.free.send(body);
    }

    /// The return side, cloned into each decode worker.
    fn worker(&self) -> crossbeam_channel::Sender<Vec<u8>> {
        self.free.clone()
    }
}

/// Reads length-prefixed records while keeping partial framing across deadline wake-ups.
///
/// The session has to wake up *before* it gives up, so it can publish [`LinkSession::Stalled`] at
/// `STALL_AFTER` instead of waiting out the 3 s session deadline (C10). The generic
/// `protocol::read_raw_interruptible` cannot report "the deadline passed" without losing the bytes of
/// a half-read record, so this keeps them: a timeout returns `Ok(None)` and the next call resumes
/// exactly where the last one stopped.
struct FrameReader {
    len: [u8; 4],
    len_filled: usize,
    body: Vec<u8>,
    body_filled: usize,
    have_len: bool,
    /// Bodies handed back after use, reused instead of allocating one per record.
    pool: Option<BodyPool>,
    /// Bodies this reader had to create (each one allocates once it is sized). A live link keeps it
    /// constant instead of one per frame — that is the C11 measurement a test pins.
    bodies: u64,
}

impl FrameReader {
    fn new() -> Self {
        Self {
            len: [0; 4],
            len_filled: 0,
            body: Vec::new(),
            body_filled: 0,
            have_len: false,
            pool: None,
            bodies: 0,
        }
    }

    fn with_pool(pool: BodyPool) -> Self {
        Self {
            pool: Some(pool),
            ..Self::new()
        }
    }

    /// Give a record body back once the session is done with it. The `VIDEO` arm hands its body to
    /// a decode job instead (which gives it back the same way after decoding).
    fn recycle(&self, body: Vec<u8>) {
        if body.capacity() > 0 {
            if let Some(pool) = &self.pool {
                pool.give(body);
            }
        }
    }

    /// Drains the record bodies that are waiting to be reused, while nothing is being decoded.
    ///
    /// Safe by ownership: a body in the free channel belongs to no read and no decode. A body a
    /// worker is decoding is not in the channel; it returns there after the decode and is drained on
    /// the next idle record. The reader's own `body` is empty between records (it is `mem::take`n
    /// when handed out), so this never touches a buffer in use.
    fn release_idle_bodies(&mut self) -> (usize, usize) {
        let Some(pool) = &self.pool else {
            return (0, 0);
        };
        let mut bodies = 0;
        let mut bytes = 0;
        while let Ok(body) = pool.returned.try_recv() {
            if !body.is_empty() {
                bodies += 1;
                bytes += body.capacity();
            }
        }
        (bodies, bytes)
    }

    /// Bodies this reader had to create rather than reuse (the C11 reuse test).
    #[cfg(test)]
    fn bodies_created(&self) -> u64 {
        self.bodies
    }

    /// One whole message, or `Ok(None)` when `deadline` passed with no complete record. The socket
    /// must have a read timeout (it does), so the deadline is checked between short reads.
    fn next(
        &mut self,
        r: &mut impl std::io::Read,
        max: usize,
        stop: &AtomicBool,
        deadline: Instant,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        use std::io::ErrorKind;
        let timed_out =
            |e: &std::io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
        loop {
            if stop.load(Ordering::Relaxed) {
                anyhow::bail!("stopped");
            }
            if !self.have_len {
                match r.read(&mut self.len[self.len_filled..]) {
                    Ok(0) => return Err(std::io::Error::from(ErrorKind::UnexpectedEof).into()),
                    Ok(n) => {
                        self.len_filled += n;
                        if self.len_filled < 4 {
                            continue;
                        }
                        let len = u32::from_be_bytes(self.len) as usize;
                        if len > max {
                            anyhow::bail!("message too large ({len} bytes, limit {max})");
                        }
                        if len == 0 {
                            // A zero-length record is legal framing and must not read the body
                            // (a zero-length read looks like EOF).
                            self.have_len = false;
                            self.len_filled = 0;
                            return Ok(Some(Vec::new()));
                        }
                        // A body a decoder has finished with is read into again; only a cold pool
                        // allocates.
                        self.body = match self.pool.as_ref().and_then(BodyPool::take) {
                            Some(body) => body,
                            None => {
                                self.bodies += 1;
                                Vec::new()
                            }
                        };
                        // **Grow only.** The bytes already in the buffer are initialised and the
                        // read below overwrites all of `[..len]` before the body is handed out, so a
                        // record no larger than the last one pays no zero-fill at all (the old
                        // `clear()` + `resize(len, 0)` memset every record — ~24 MB/s at 1080p60
                        // q92, ~2 GB/s on 4K lossless). Only a record bigger than anything this
                        // buffer has held zeroes the new tail (`resize` writes just that tail).
                        // `truncate` is sound because the length is what the read must fill.
                        if self.body.len() < len {
                            self.body.resize(len, 0);
                        } else {
                            self.body.truncate(len);
                        }
                        self.body_filled = 0;
                        self.have_len = true;
                    }
                    Err(e) if timed_out(&e) => {
                        if Instant::now() >= deadline {
                            return Ok(None);
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
                continue;
            }
            match r.read(&mut self.body[self.body_filled..]) {
                Ok(0) => return Err(std::io::Error::from(ErrorKind::UnexpectedEof).into()),
                Ok(n) => self.body_filled += n,
                Err(e) if timed_out(&e) => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(e.into()),
            }
            if self.body_filled == self.body.len() {
                self.have_len = false;
                self.len_filled = 0;
                return Ok(Some(std::mem::take(&mut self.body)));
            }
        }
    }
}

/// A queued decode: `(seq, arrived_us, record body)`.
///
/// The body is the **whole message as it came off the socket** — `[u8 kind][payload]` — moved out of
/// the reader rather than having its payload copied (C11). The decoder skips the kind byte, so the
/// picture is read from the buffer the read already filled. The job owns the buffer; the reader has
/// no reference to it until the worker hands it back through [`BodyPool`], which is why no `Arc` is
/// needed (nothing is shared, only moved).
type DecodeJob = (u64, u64, Vec<u8>);

/// Decodes one queued record body into a frame.
///
/// Split out of the worker loop so the tests can drive exactly the path the worker does: the payload
/// is `body[1..]` (the kind byte is skipped, not stripped), and the decode borrows it in place. It
/// returns the sender's dispatch stamp (0 when the payload has no header) and the frame.
///
/// `nv12` asks a JPEG link for NV12 planes instead of BGRA ([`codec::JpegDecoder::decode_nv12`],
/// chosen by `LinkReceiver::set_nv12_decode`); a picture that cannot be NV12 — 4:4:4, or anything the
/// planes call refuses — is still decoded to BGRA, so asking never loses a picture.
fn decode_record(
    body: &[u8],
    kind: CodecKind,
    jpeg: &mut Option<codec::JpegDecoder>,
    lossless: &mut LosslessDecoder,
    nv12: bool,
) -> (u64, Option<VideoFrame>) {
    let parsed = codec::parse_header(body.get(1..).unwrap_or_default());
    let ts = parsed.map_or(0, |p| p.0);
    let frame = parsed.and_then(|(_, w, h, data)| match kind {
        CodecKind::Jpeg => {
            let d = jpeg.as_mut()?;
            if nv12 {
                d.decode_nv12(data, w, h).or_else(|| d.decode(data, w, h))
            } else {
                d.decode(data, w, h)
            }
        }
        CodecKind::Lossless => lossless.decode(data, w, h),
        CodecKind::Stream => None,
    });
    (ts, frame)
}

/// Whether a decoder can start on these bytes of a video stream: its tables, then a keyframe. That is
/// what the sender's answer to [`kind::WANT_KEY`] begins with.
fn begins_with_a_keyframe(ts: &[u8]) -> bool {
    let packets = crate::ts::Scanner::default().feed(&ts[..ts.len().min(4 * crate::ts::PACKET)]);
    packets
        .first()
        .is_some_and(|p| p.1 == crate::ts::Packet::Pat)
        && packets.iter().any(|p| p.1 == crate::ts::Packet::Keyframe)
}

/// Asks the sender for a keyframe: `kind::WANT_KEY`, no payload (C5(b)).
///
/// The reply is not a message of its own — the sender simply makes its next picture a keyframe, which
/// is what a late joiner already gets. A peer that does not know the kind ignores it; the caller's
/// [`KEY_WAIT_MAX`] deadline is the fallback for that.
///
/// The cipher guard is held across the write, not just the seal: the pinger sends on this same
/// logical stream from its own thread, and two records must never interleave on the wire.
fn ask_for_key(tx: &Mutex<Cipher>, w: &mut TcpStream) -> bool {
    let mut cipher = tx.lock();
    let Ok(sealed) = cipher.seal(protocol::frame(kind::WANT_KEY, &[])) else {
        return false;
    };
    protocol::write_raw(w, &sealed).is_ok()
}

/// Clears the BGRA conversion cache on the idle edge. This is a **copy** cache: a consumer that
/// already holds a clone keeps its own pixels, so dropping the cache's `Arc` never invalidates a
/// picture; the next `latest_frame` reconverts. Returns the bytes released through `stats`.
fn release_bgra_cache(bgra: &Mutex<Option<(usize, VideoFrame)>>, stats: &ReceiverStats) {
    if let Some((_, f)) = bgra.lock().take() {
        stats.record_bgra_cache(f.data.len());
    }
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
    nv12_decode: &Arc<AtomicBool>,
    bgra: Arc<Mutex<Option<(usize, VideoFrame)>>>,
    attempt_start: Instant,
    reconnect_from: Option<Instant>,
    // The reconnect loop's cross-session verdict on the in-process decoder: `true` once this
    // machine has proven it dead (no usable video-decode device), so later sessions start in
    // software FFmpeg instead of re-walking the same dead end.
    native_dead: &mut bool,
) -> anyhow::Result<()> {
    let sock = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("can't resolve {addr}"))?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_secs(3))?;
    protocol::tune_socket(&stream);
    // The other half of the backlog bound (L1): what this side's kernel may hold for us. Autotuned,
    // so this is the baseline the stack started from.
    {
        let (send, recv) = protocol::socket_buffers(&stream);
        if send > 0 && recv > 0 {
            stats.socket_send_bytes.store(send, Ordering::Relaxed);
            stats.socket_recv_bytes.store(recv, Ordering::Relaxed);
        }
    }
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
    // The reader is a **clone**, and on Windows a duplicated socket keeps the options it had when it
    // was duplicated (measured: a timeout set on the original afterwards never reaches the clone).
    // Without this line the session's reader kept the handshake's 5 s timeout, so a dead socket was
    // only noticed after 5 s — and the 1.5 s stall / 3 s silence deadlines below never fired on time.
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)))?;
    *stats.sender_name.lock() = hello.name.clone();
    *stats.codec.lock() = format!("{:?}", hello.codec);
    *stats.error.lock() = None;
    // A (re)connect is a new stream: the quality window's timestamps and gaps do not carry over.
    stats.begin_quality(hello.fps);
    // The previous session's decode workers are gone; their per-worker gauge entries would never be
    // subtracted. The cumulative release/reacquire counters are lifetime totals and stay.
    stats.reset_decoder_pools();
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
        let w = stream.try_clone()?;
        let stats = stats.clone();
        spawn_pinger(tx, alive, w, stats);
    }
    // C5(b): the session's own writer, for the one control message the receive loop sends
    // (`WANT_KEY`). It shares the cipher with the pinger — the mutex is what keeps the nonce counter
    // in step between the two senders.
    let mut ctl = stream.try_clone()?;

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
    // One release channel per worker: a token must reach *that* worker's pool, so a shared queue
    // (where one worker could take two) is not enough. It is still the idle edge that sends them,
    // not a timer; a worker that is mid-decode takes its token when it comes back to the loop.
    // Shared with the workers and the native stream decoder: true while the source is un-drawn. A
    // release token that arrives after the resume (a worker was mid-decode) sees false and skips, so
    // it can never pull a working buffer from under a picture that is being decoded again. Declared
    // before the workers because each one captures a clone.
    let idle_now = Arc::new(AtomicBool::new(false));
    let mut release_txs = Vec::with_capacity(workers);
    let mut release_rxs = Vec::with_capacity(workers);
    for _ in 0..workers {
        let (tx, rx) = crossbeam_channel::bounded::<()>(1);
        release_txs.push(tx);
        release_rxs.push(rx);
    }
    let (job_tx, job_rx) = crossbeam_channel::bounded::<DecodeJob>(workers * 2);
    let (done_tx, done_rx) = crossbeam_channel::unbounded::<Decoded>();
    // Record bodies come back here after a decode (and after a record the session consumed), so the
    // reader stops allocating one per picture. See `BodyPool`.
    let body_pool = BodyPool::new();
    // All receive-path stamps use the timeline's monotonic clock (never the sender's wall clock).
    let clock = timeline.lock().clock;
    // §14.20: a hardware link's pictures can live in a small ring of shared textures, and every one
    // the timeline holds pins a slot. Tell it how deep the ring is so its cap always leaves the
    // decoder room to publish; a JPEG/lossless link has no ring and keeps the plain adaptive cap.
    timeline
        .lock()
        .set_ring_depth(if hello.codec == CodecKind::Stream {
            gpu_ring_depth()
        } else {
            None
        });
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
    // Set by the lossless worker when a picture could not be read (see `IdleGate::chain_broke`).
    let chain_broke = Arc::new(AtomicBool::new(false));
    let mut decoders = Vec::new();
    if hello.codec != CodecKind::Stream {
        for i in 0..workers {
            let release_rx = release_rxs.remove(0);
            let (job_rx, done_tx, codec_kind, stats, clock, idle_now) = (
                job_rx.clone(),
                done_tx.clone(),
                hello.codec,
                stats.clone(),
                clock,
                idle_now.clone(),
            );
            let recycle = body_pool.worker();
            let nv12_wanted = nv12_decode.clone();
            let chain_broke = chain_broke.clone();
            decoders.push(spawn_decode_worker(
                i,
                release_rx,
                job_rx,
                done_tx,
                codec_kind,
                stats,
                clock,
                idle_now,
                recycle,
                nv12_wanted,
                chain_broke,
            )?);
        }
    }
    drop((job_rx, done_tx.clone()));
    // Set by the presenter when a lossless orderer stalls: skipping a delta would corrupt the chain,
    // so the session ends and reconnects (the sender forces a keyframe for a joining client, which is
    // the recovery path — no wire message needed).
    let decode_stalled = Arc::new(AtomicBool::new(false));
    let presenter = spawn_presenter(
        done_rx,
        timeline.clone(),
        stats.clone(),
        offset.clone(),
        hello.fps,
        pace,
        hello.codec,
        decode_stalled.clone(),
    )?;
    let mut seq = 0u64;
    let mut stream_sink: Option<StreamSink> = None;
    // In-process decoding is tried first; FERROUS_LINK_FFMPEG=1 (or any failure) keeps FFmpeg doing it.
    // A machine that already proved the in-process decoder dead keeps that proof (`native_dead`
    // in the reconnect loop): software FFmpeg from the first chunk instead of another dead end.
    let mut native_ok = !*native_dead && std::env::var_os("FERROUS_LINK_FFMPEG").is_none();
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
    // A stream link decodes in its sink, not in the workers, so it has no pool to hand bodies back
    // to: attaching one would just accumulate every record's buffer in an unread channel.
    let mut framed = if hello.codec == CodecKind::Stream {
        FrameReader::new()
    } else {
        FrameReader::with_pool(body_pool)
    };
    // C5(b): the decode-idle gate. Stepped only when a picture record arrives — nothing polls.
    let mut gate = IdleGate::default();
    // C5(b), the layer beneath the timeline trim: the idle edge tells the decode workers to give
    // their pooled pictures back. `was_idle` makes it one release per idle episode, not per record.
    let mut was_idle = false;
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        // L16: the presenter gave up on a missing lossless delta; only a fresh session (and the
        // sender's forced keyframe on join) can resynchronise the chain.
        if decode_stalled.load(Ordering::Relaxed) {
            let e = anyhow::Error::new(DecodeStalled);
            stats.error.lock().replace(format!("link lost: {e}"));
            break Err(e);
        }
        // Two deadlines on one silence clock (C10): `STALL_AFTER` publishes `Stalled` (and makes
        // `connected` false) without tearing the session down, `SESSION_SILENCE` ends it. Before the
        // stall fires, the read waits for the stall; after it, for the session end — so a dead socket
        // costs one wake per socket timeout, not a spin.
        let now = Instant::now();
        let end_at = last_rx + SESSION_SILENCE;
        if now >= end_at {
            let e = anyhow::Error::new(TransportLost(SESSION_SILENCE));
            stats.error.lock().replace(format!("link lost: {e}"));
            break Err(e);
        }
        let stall_at = last_rx + STALL_AFTER;
        let deadline = if now < stall_at { stall_at } else { end_at };
        let raw = match framed.next(&mut reader, protocol::MAX_MESSAGE, stop, deadline) {
            Ok(Some(r)) => {
                last_rx = Instant::now();
                stats.mark_resumed();
                r
            }
            // The stall deadline passed while the session is still inside its silence budget.
            Ok(None) => {
                stats.mark_stalled();
                continue;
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
        let Some(&k) = body.first() else {
            continue;
        };
        // The payload follows the one-byte message type. Held only for the checks an arm needs: the
        // VIDEO arm *moves* `body` into the decode job, so the payload must not be copied out of it.
        let p = &body[1..];
        match k {
            kind::VIDEO => {
                stats.record_received();
                // The payload starts with the sender's dispatch stamp: that is the frame's slot in
                // the sender's cadence, used for jitter/loss/reorder (see quality.rs).
                let parsed = codec::parse_header(p);
                if let Some((ts, _, _, _)) = parsed {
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
                // Release the ring and stop decoding. JPEG resumes on the next picture — every one is
                // independent — but a lossless picture is a delta against the last **decoded** one,
                // and the ones skipped during the pause are gone, so its gate stays shut until a
                // keyframe arrives (C5(b)) and the sender is asked for one.
                //
                // C10: the **first** picture of a session is never idle-skipped. A source that is
                // re-drawn exactly when its link reconnects would otherwise lose the one picture the
                // new session brings (a static sender then only repeats), and the UI would sit in
                // `Recovering` with nothing to show. One decode per session is bounded and cheap.
                let idle = !stats.awaiting_picture() && timeline.lock().trim_idle();
                if idle != was_idle {
                    was_idle = idle;
                    idle_now.store(idle, Ordering::Relaxed);
                    if idle {
                        // One release per worker; the queue is empty while idle (the arms below skip
                        // every picture), so this cannot push out a job. A worker still finishing the
                        // last picture takes its token when it comes back to the queue.
                        for tx in &release_txs {
                            let _ = tx.try_send(());
                        }
                        // The BGRA conversion cache is a copy; a consumer's clone stays alive.
                        release_bgra_cache(&bgra, stats);
                    }
                }
                let chained = hello.codec == CodecKind::Lossless;
                let key =
                    chained && parsed.is_some_and(|(_, _, _, data)| codec::lossless_is_key(data));
                if chained && chain_broke.swap(false, Ordering::Relaxed) {
                    gate.chain_broke(Instant::now());
                }
                let step = gate.step(idle, chained, key, Instant::now());
                if step != Step::Decode {
                    if idle {
                        stats.record_idle_skip();
                    } else {
                        // Received while the chain was down: a real drop (the consumer is drawing,
                        // there is just no picture it can use yet), not an idle skip.
                        stats.record_dropped();
                    }
                    if step == Step::SkipAndAsk {
                        // Best effort: the pinger owns "the transport is dead" detection, so a
                        // failed write here is not this loop's business.
                        let _ = ask_for_key(&tx, &mut ctl);
                    }
                    if gate.key_wait_expired(Instant::now()) {
                        let e = anyhow::Error::new(KeyframeStalled);
                        stats.error.lock().replace(format!("link lost: {e}"));
                        break Err(e);
                    }
                    framed.recycle(body);
                    if idle {
                        // The just-recycled body plus anything a finished decode returned since the
                        // previous record: the free channel is owned by this reader, and every body
                        // in it belongs to no read or decode.
                        let (bodies, bytes) = framed.release_idle_bodies();
                        stats.record_idle_bodies(bodies, bytes);
                    }
                    continue;
                }
                // The record body moves to the decoder — `[kind][payload]`, which the decoder skips —
                // so the payload is never copied out of the buffer the read already filled (C11).
                let job = (seq, arrived, body);
                if hello.codec == CodecKind::Lossless {
                    // Deltas can't be skipped, but the send is bounded: a wedged worker must not
                    // park the session (and with it `LinkReceiver::drop`) forever — a channel send
                    // is not woken by shutting the socket. On expiry the session ends and
                    // reconnects; the sender forces a keyframe for a joining client, which
                    // resynchronises the chain.
                    match job_tx.send_timeout(job, LOSSLESS_JOB_GIVE_UP) {
                        Ok(()) => seq += 1,
                        Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => {
                            let e = anyhow::anyhow!(
                                "lossless decoder took no picture in {} s",
                                LOSSLESS_JOB_GIVE_UP.as_secs()
                            );
                            stats.error.lock().replace(format!("link lost: {e}"));
                            break Err(e);
                        }
                        Err(_) => break Err(anyhow::anyhow!("decoder stopped")),
                    }
                } else {
                    match job_tx.try_send(job) {
                        Ok(()) => seq += 1,
                        // Every decoder busy and a backlog waiting: this PC
                        // can't decode this fast; skip rather than lag. That is a backlog drop,
                        // not a decode failure (L7) — the decoder never saw the picture.
                        Err(crossbeam_channel::TrySendError::Full(job)) => {
                            stats.decode_backlog_drops.fetch_add(1, Ordering::Relaxed);
                            stats.record_dropped();
                            framed.recycle(job.2);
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
                let trimmed = timeline.lock().trim_idle();
                let idle = !stats.awaiting_picture() && trimmed;
                if idle != was_idle {
                    was_idle = idle;
                    idle_now.store(idle, Ordering::Relaxed);
                    if idle {
                        for tx in &release_txs {
                            let _ = tx.try_send(());
                        }
                        release_bgra_cache(&bgra, stats);
                    }
                }
                let chained = hello.codec == CodecKind::Lossless;
                if gate.repeat(idle, chained, Instant::now()) {
                    let _ = ask_for_key(&tx, &mut ctl);
                }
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
                framed.recycle(body);
                if idle {
                    let (bodies, bytes) = framed.release_idle_bodies();
                    stats.record_idle_bodies(bodies, bytes);
                }
            }
            kind::STREAM => {
                if p.len() <= 8 {
                    framed.recycle(body);
                    continue;
                }
                // C5(b): nothing has drawn this source for a second, so stop decoding, and let the
                // decoder (its pictures, or a whole FFmpeg) go: it could not continue after the gap.
                // The "no picture for 3 s" watchdog is reset here, or the pause would read as a dead
                // decoder and switch it to FFmpeg.
                let idle = !stats.awaiting_picture() && timeline.lock().trim_idle();
                if idle != was_idle {
                    was_idle = idle;
                    idle_now.store(idle, Ordering::Relaxed);
                    if idle {
                        release_bgra_cache(&bgra, stats);
                        stream_sink = None;
                    }
                }
                let step = gate.stream(idle, || begins_with_a_keyframe(&p[8..]), Instant::now());
                if step != Step::Decode {
                    stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
                    if idle {
                        stats.record_idle_skip();
                    }
                    if step == Step::SkipAndAsk {
                        let _ = ask_for_key(&tx, &mut ctl);
                    }
                    if gate.key_wait_expired(Instant::now()) {
                        let e = anyhow::Error::new(KeyframeStalled);
                        stats.error.lock().replace(format!("link lost: {e}"));
                        break Err(e);
                    }
                    framed.recycle(body);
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
                            idle_now.clone(),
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
                                // Machine-level: every later session starts in software too.
                                *native_dead = true;
                                // The in-process hardware decoder could not open, which on this
                                // machine means no usable video-decode device: ask FFmpeg for
                                // software decode rather than spend the watchdog's 3 s finding out.
                                match StreamSink::ffmpeg(
                                    ffmpeg,
                                    hello.width,
                                    hello.height,
                                    hello.fps,
                                    timeline.clone(),
                                    stats.clone(),
                                    false,
                                ) {
                                    Ok(sink) => Some(sink),
                                    // Break so the teardown still clears the timeline.
                                    Err(e) => break Err(e),
                                }
                            }
                        }
                    } else {
                        // No in-process decoder at all: software decode (see above).
                        match StreamSink::ffmpeg(
                            ffmpeg,
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                            false,
                        ) {
                            Ok(sink) => Some(sink),
                            Err(e) => break Err(e),
                        }
                    };
                }
                // Bounded offer: the session thread never waits on a decoder channel or pipe for
                // longer than `STREAM_WRITE_TIMEOUT` at a time, so `stop` is always seen (audit #4).
                let wrote = stream_sink
                    .as_ref()
                    .is_some_and(|sink| sink.write(&p[8..], arrived, stop));

                // The in-process decoder gave up, or showed nothing for a few seconds: hand over to
                // FFmpeg (which starts showing at the next keyframe, at most a second away). The
                // same no-picture watchdog takes FFmpeg's **hardware** decoder to software: a
                // machine whose D3D11 device has no video-decode interface (the CI runner's
                // `d3d11va` init returns E_NOINTERFACE) plays nothing otherwise, and hardware
                // decoding is an optimisation while a picture is the contract.
                //
                // A decoder that **died** with its chunk (its process exited and the pipe broke, or
                // it refused one for [`STREAM_WRITE_GIVE_UP`]) hands over the same way. Ending the
                // session instead would only have the reconnect loop walk the same dead end again:
                // on the runner the `-hwaccel auto` child exits before the 3 s watchdog can see it,
                // and "decoder stopped" (a non-transient error, so the retry sits at the 2 s cap)
                // repeated for the whole test — roughly ten identical dead ends in 30 s, no picture.
                let shown_nothing = stats.frames.load(Ordering::Relaxed) == stream_watch.1
                    && stream_watch.0.elapsed() > Duration::from_secs(3);
                let handover = if !wrote && !stop.load(Ordering::Relaxed) {
                    let (native, hwaccel) = stream_sink
                        .as_ref()
                        .map(|s| (s.native, s.hwaccel))
                        .unwrap_or((false, false));
                    if native {
                        // The in-process decoder's writer thread died with its chunk: the same
                        // machine-level failure as not opening or giving up, so later sessions
                        // start in software too (`native_dead` in the reconnect loop).
                        *native_dead = true;
                    }
                    handover_after_death(native, hwaccel)
                } else {
                    match &stream_sink {
                        Some(sink) if sink.native => {
                            if sink.failed.load(Ordering::Relaxed) {
                                log::warn!("Ferrous Link: in-process decoder stopped ({}); switching to FFmpeg", sink.why.lock());
                                // Machine-level: see `native_dead` in the reconnect loop.
                                *native_dead = true;
                                Some(Handover::Ffmpeg)
                            } else if shown_nothing {
                                log::warn!("Ferrous Link: in-process decoder showed no picture; switching to FFmpeg");
                                Some(Handover::Ffmpeg)
                            } else {
                                None
                            }
                        }
                        Some(sink) if sink.hwaccel && shown_nothing => {
                            log::warn!("Ferrous Link: the hardware decoder showed no picture; decoding in software");
                            Some(Handover::Software)
                        }
                        _ => None,
                    }
                };
                match handover {
                    Some(handover) => {
                        let hwaccel = matches!(handover, Handover::Ffmpeg);
                        native_ok = false;
                        match StreamSink::ffmpeg(
                            ffmpeg,
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                            hwaccel,
                        ) {
                            Ok(sink) => stream_sink = Some(sink),
                            Err(e) => break Err(e),
                        }
                        stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
                    }
                    // Only the software decoder's own failure ends the session: a hardware stage
                    // handed over above, and a `stop` ends the loop on its next check anyway.
                    None if !wrote => break Err(anyhow::anyhow!("decoder stopped")),
                    None => {}
                }
                let frames = stats.frames.load(Ordering::Relaxed);
                if frames != stream_watch.1 {
                    stream_watch = (Instant::now(), frames);
                } else if stream_watch.0.elapsed() > Duration::from_secs(5) {
                    break Err(anyhow::anyhow!(
                        "no picture from the hardware stream; reconnecting"
                    ));
                }
                // The sink copied what it needed (a pipe write / decode call); the record is free.
                framed.recycle(body);
            }
            kind::AUDIO => {
                // Held until its due time on the pacer's clock, so it lines up with the picture
                // instead of playing `delay_us` (1–9 frames) ahead of it.
                if let Some(delay) = &audio_delay {
                    delay.push(p, arrived);
                }
                framed.recycle(body);
            }
            kind::PONG if p.len() >= 16 => {
                let sent = u64::from_be_bytes(p[0..8].try_into().unwrap());
                let remote = u64::from_be_bytes(p[8..16].try_into().unwrap());
                let now = protocol::now_us();
                let rtt = now.saturating_sub(sent);
                // Same clamp as `latency_ms` below: a wall-clock jump or a late PONG must not wrap
                // the gauge.
                stats.rtt_ms.store(
                    (rtt / 1000).min(u64::from(u32::MAX)) as u32,
                    Ordering::Relaxed,
                );
                // remote clock at `now` ≈ remote + rtt/2. Saturating: `remote` comes off the wire,
                // and a value above `i64::MAX` would overflow this arithmetic (a panic in debug).
                *offset.lock() = i64::try_from(remote)
                    .unwrap_or(i64::MAX)
                    .saturating_add((rtt / 2) as i64)
                    .saturating_sub(now as i64);
                framed.recycle(body);
            }
            _ => framed.recycle(body),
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

/// The session pinger (split out of [`session`]): one round trip per second for RTT and clock offset.
fn spawn_pinger(
    tx: Arc<Mutex<Cipher>>,
    alive: Arc<AtomicBool>,
    mut w: TcpStream,
    stats: Arc<ReceiverStats>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        while alive.load(Ordering::Relaxed) {
            // The guard is held across the write: the session thread sends `WANT_KEY` through
            // this same cipher and socket, so the two records must not interleave.
            let mut cipher = tx.lock();
            let Ok(sealed) = cipher.seal(protocol::frame(
                kind::PING,
                &protocol::now_us().to_be_bytes(),
            )) else {
                break;
            };
            if protocol::write_raw(&mut w, &sealed).is_err() {
                // A failed write is the earliest proof the transport is dead (the peer's socket
                // is gone, or TCP gave up). Shut the socket so the reader wakes now instead of
                // waiting out the silence deadline — the receiver can then say "stalled" and
                // reconnect without the app ever showing a frozen picture as live (C10).
                stats.mark_stalled();
                let _ = w.shutdown(Shutdown::Both);
                break;
            }
            drop(cipher);
            let _ = w.flush();
            thread::sleep(Duration::from_secs(1));
        }
    })
}

/// One decode worker (split out of [`session`]): decodes whole frames (JPEG) or ordered deltas (lossless).
#[allow(clippy::too_many_arguments)]
fn spawn_decode_worker(
    i: usize,
    release_rx: crossbeam_channel::Receiver<()>,
    job_rx: crossbeam_channel::Receiver<DecodeJob>,
    done_tx: crossbeam_channel::Sender<Decoded>,
    codec_kind: CodecKind,
    stats: Arc<ReceiverStats>,
    clock: Clock,
    idle_now: Arc<AtomicBool>,
    recycle: crossbeam_channel::Sender<Vec<u8>>,
    nv12_wanted: Arc<AtomicBool>,
    chain_broke: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    Ok(thread::Builder::new()
        .name(format!("link-decode-{i}"))
        .spawn(move || {
            // L17: decode work yields to the game and the encoder on this PC (default
            // below-normal; `FERROUS_LINK_DECODE_PRIORITY=normal` turns it off).
            apply_decode_priority();
            let mut jpeg = codec::JpegDecoder::new().ok();
            let mut lossless = LosslessDecoder::default();
            // This worker's contribution to the summed pool gauge. Only this thread
            // updates it, so a delta against the atomics is exact without a lock.
            let mut reported_pool = (0u32, 0u64);
            // Fresh allocations to charge to the resume, set when this worker releases.
            let mut reacquire_from: Option<u64> = None;
            loop {
                let mut job: Option<DecodeJob> = None;
                let mut got_release = false;
                let mut disconnected = false;
                crossbeam_channel::select! {
                    recv(job_rx) -> msg => match msg {
                        Ok(j) => job = Some(j),
                        Err(_) => disconnected = true,
                    },
                    recv(release_rx) -> rel => {
                        if rel.is_err() {
                            // The session is over; do not wait on a closed channel.
                            disconnected = true;
                        } else {
                            got_release = true;
                        }
                    }
                }
                if disconnected {
                    break;
                }
                if got_release {
                    // C5b: nobody is drawing the source, so give the pooled pictures
                    // and the decode scratch back. The timeline trim above kept one
                    // picture; these are the decoder's cold copies of six (per worker)
                    // and its NV12 planar target. A consumer still holding a picture
                    // keeps it alive; the pool simply forgets it. The planar buffer is
                    // a working buffer, which is why this runs only here, between jobs.
                    let (pictures, bytes, scratch) = jpeg
                        .as_mut()
                        .map(|d| d.release_pooled_frames())
                        .unwrap_or((0, 0, 0));
                    stats.record_decoder_release(pictures, bytes);
                    stats.record_decoder_scratch(scratch);
                    stats.note_decoder_pool(&mut reported_pool, (0, 0));
                    if pictures > 0 {
                        reacquire_from = jpeg.as_ref().map(codec::JpegDecoder::fresh_frames);
                    }
                    // The lossless pair is working memory, not a pool of Arcs: only
                    // drop it while the session is still idle. A token that arrives
                    // after the resume (this worker was mid-decode) must not pull the
                    // reference from under the keyframe that just rebuilt it.
                    if idle_now.load(Ordering::Relaxed) {
                        let (frames, bytes) = lossless.release_scratch();
                        stats.record_lossless_scratch(frames, bytes);
                    }
                    continue;
                }
                let Some((seq, arrived, body)) = job else {
                    break;
                };
                // Read per picture, not once per session: whoever chooses NV12 can
                // change its mind (a compositor losing its device) without a reconnect.
                let nv12 = nv12_wanted.load(Ordering::Relaxed);
                let (ts, frame) = decode_record(&body, codec_kind, &mut jpeg, &mut lossless, nv12);
                if frame.is_none() && codec_kind == CodecKind::Lossless {
                    chain_broke.store(true, Ordering::Relaxed);
                }
                // Publish the pool gauge (and, after a release, how many pictures the
                // resume had to allocate fresh).
                if let Some(d) = jpeg.as_ref() {
                    let (frames, bytes) = d.pooled_frames();
                    stats.note_decoder_pool(&mut reported_pool, (frames as u32, bytes as u64));
                    if let Some(from) = reacquire_from.take() {
                        stats.record_decoder_reacquired(d.fresh_frames().saturating_sub(from));
                    }
                }
                // The picture's pixels live in the decoder's own frame (or a pooled
                // `VideoFrame`), so the record body can go straight back for reuse.
                recycle.send(body).ok();
                // Stamp decode completion here, not in the presenter: the presenter's
                // wait for an earlier sequence number is not decode time.
                let decoded_us = if stats.timing_enabled() {
                    clock.now_us()
                } else {
                    arrived
                };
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
        })?)
}

/// The presenter/orderer (split out of [`session`]): puts decode results back in order and gives each its due time.
#[allow(clippy::too_many_arguments)]
fn spawn_presenter(
    done_rx: crossbeam_channel::Receiver<Decoded>,
    timeline: Arc<Mutex<Timeline>>,
    stats: Arc<ReceiverStats>,
    offset: Arc<Mutex<i64>>,
    fps: u32,
    pace: Arc<PaceClock>,
    codec: CodecKind,
    stalled_flag: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    Ok(thread::Builder::new()
        .name("link-present".into())
        .spawn(move || {
            // L17: the orderer/presenter is decode-side work; same policy as the workers.
            apply_decode_priority();
            let mut pacer = Pacer::new(fps, pace);
            let mut orderer = Orderer::new();
            // HUNT-LOGGING #8: starts at "now", so the first stall of this session logs and the
            // rest wait for the window; the counters keep every stall either way.
            let mut next_stall_warn = Instant::now();
            // One picture, from decode completion to the timeline (or the counters that say why
            // it never got there).
            let mut present = |d: Decoded| {
                if d.frame.is_none() && !d.repeat {
                    stats.decode_errors.fetch_add(1, Ordering::Relaxed);
                    stats.record_dropped();
                    return;
                }
                if d.frame.is_some() {
                    stats.record_decode(d.arrived, d.decoded_us);
                }
                let mut t = timeline.lock();
                let ready = t.now_us();
                let (due, late) = pacer.due(d.ts, d.arrived, ready);
                // A repeat only means something once a picture is showing.
                if d.repeat && t.current.is_none() && t.queue.is_empty() {
                    return;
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
            };
            loop {
                match done_rx.recv_timeout(ORDERER_TICK) {
                    Ok(d) => {
                        for d in orderer.push(d) {
                            present(d);
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        // L16: is a sequence number missing while newer pictures wait?
                        let Some(waited) = orderer.stalled_for(Instant::now()) else {
                            continue;
                        };
                        let (skipped, count) = orderer.skip_ahead();
                        stats.record_orderer_stall(waited);
                        // HUNT-LOGGING #8: the counters keep every stall; the line keeps the
                        // window. The message still carries the cumulative stall count.
                        if Instant::now() >= next_stall_warn {
                            log::warn!(
                                "Ferrous Link: the decode orderer waited {} ms for a missing \
                                 picture (stall {}); skipped {skipped} sequence number(s). {}",
                                waited.as_millis(),
                                count,
                                if codec == CodecKind::Lossless {
                                    "Lossless deltas need a keyframe: reconnecting"
                                } else {
                                    "JPEG pictures are independent: continuing with the newest"
                                }
                            );
                            next_stall_warn = Instant::now() + ORDERER_STALL_WARN;
                        }
                        if codec == CodecKind::Lossless {
                            // A skipped delta would corrupt every later picture until the next
                            // keyframe (120 frames away). Reconnect instead: the sender forces a
                            // keyframe for a joining receiver.
                            stalled_flag.store(true, Ordering::Relaxed);
                            break;
                        }
                        // JPEG: drop the frozen picture so the consumer cannot keep showing it,
                        // then hand over whatever is waiting (all due in the past → the newest).
                        timeline.lock().clear();
                        for d in orderer.drain() {
                            present(d);
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        })?)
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
mod reconnect_tests {
    use super::*;
    use std::net::TcpListener;

    /// A bounded poll: `f` until it is true or `limit` passes. Returns the final answer.
    fn wait_until(mut f: impl FnMut() -> bool, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }

    /// C10: the retry schedule is fast for the first window, then doubles to a 2 s cap, and the
    /// jitter only widens it by ±20 %.
    #[test]
    fn the_retry_schedule_is_fast_then_backs_off() {
        // Inside the fast window every attempt is one step, whatever its number.
        for attempt in 1..40 {
            assert_eq!(
                retry_delay(attempt, true, 0),
                FAST_RETRY,
                "attempt {attempt} inside the fast window"
            );
        }
        // After it, 250 / 500 / 1000 / 2000 and then the cap.
        let slow: Vec<u64> = (1..=6)
            .map(|a| retry_delay(a, false, 0).as_millis() as u64)
            .collect();
        assert_eq!(slow, vec![250, 500, 1000, 2000, 2000, 2000]);
        assert!(
            slow.iter().max().copied().unwrap() <= RETRY_CAP.as_millis() as u64,
            "never worse than the old fixed 2 s"
        );
        // Jitter is bounded and actually applied.
        for bp in [-2_000, -1_000, 0, 1_000, 2_000] {
            let d = retry_delay(4, false, bp).as_millis() as i64;
            assert!((1_600..=2_400).contains(&d), "jitter {bp} bp gave {d} ms");
        }
        assert_ne!(retry_delay(4, false, -2_000), retry_delay(4, false, 2_000));
        // The jitter source stays inside its own bound.
        for attempt in 0..1_000 {
            assert!((-2_000..=2_000).contains(&jitter_bp(attempt)));
        }
        // A stop during the wait returns immediately, so a dropped receiver never sleeps out the
        // backoff.
        let stop = AtomicBool::new(false);
        let t = Instant::now();
        assert!(wait_unless_stopped(Duration::from_millis(30), &stop));
        assert!(t.elapsed() >= Duration::from_millis(25));
        let stop = AtomicBool::new(true);
        let t = Instant::now();
        assert!(!wait_unless_stopped(Duration::from_secs(5), &stop));
        assert!(t.elapsed() < Duration::from_millis(100), "stopped at once");
    }

    /// A decoder that died with its chunk hands over to the next stage, never to a reconnect: on a
    /// machine with no usable video-decode interface the reconnect loop would walk the same dead
    /// end again (the CI runner's `-hwaccel auto` child exits, the pipe breaks, and the session
    /// used to end — then repeat — for the whole test). Only the software decoder's own failure
    /// is terminal.
    #[test]
    fn a_dead_decoder_hands_over_instead_of_reconnecting() {
        assert!(matches!(
            handover_after_death(true, false),
            Some(Handover::Ffmpeg)
        ));
        assert!(matches!(
            handover_after_death(false, true),
            Some(Handover::Software)
        ));
        assert!(
            handover_after_death(false, false).is_none(),
            "the software decoder failing ends the session"
        );
    }

    /// C10: a session that has come up but not shown a picture yet is `Recovering`, not `Live`;
    /// `connected` follows the state so a UI can never show "live" through a dead socket.
    #[test]
    fn the_state_says_recovering_until_a_picture_is_displayed() {
        let stats = ReceiverStats::default();
        assert_eq!(stats.session_state(), LinkSession::Connecting);
        assert!(!stats.connected.load(Ordering::Relaxed));

        stats.record_connected(Instant::now(), Instant::now(), None);
        assert_eq!(stats.session_state(), LinkSession::Recovering);
        assert!(stats.connected.load(Ordering::Relaxed));

        let stamp = FrameStamp {
            received_us: 1,
            decoded_us: 2,
            due_us: 3,
            sched_lat_us: 0,
            late: false,
            seq: 1,
        };
        stats.record_displayed(&stamp, 4);
        assert_eq!(stats.session_state(), LinkSession::Live);

        // A dead transport is never "live".
        stats.mark_stalled();
        assert_eq!(stats.session_state(), LinkSession::Stalled);
        assert!(!stats.connected.load(Ordering::Relaxed));
        assert!(!stats.is_live());

        // Data back inside the session: live again, same session clock.
        stats.mark_resumed();
        assert_eq!(stats.session_state(), LinkSession::Live);

        // Session over: reconnecting, and the "recovering" flag is not carried into it.
        stats.mark_disconnected();
        assert_eq!(stats.session_state(), LinkSession::Reconnecting);
        assert!(!stats.awaiting_picture());
        stats.set_state(LinkSession::Stopped);
        assert_eq!(stats.session_state(), LinkSession::Stopped);
        assert!(!stats.is_live());
    }

    /// The receive-side stall deadline is short enough to matter and long enough not to fire on a
    /// live link: the sender answers a PING every second, so 1.5 s is one missed PING plus slack.
    #[test]
    fn the_stall_deadline_is_between_one_and_two_seconds() {
        assert!(STALL_AFTER >= Duration::from_secs(1));
        assert!(STALL_AFTER < SESSION_SILENCE);
        assert!(SESSION_SILENCE <= Duration::from_secs(3));
        assert!(FAST_RETRY <= Duration::from_millis(250));
        assert!(FAST_RETRY_WINDOW >= Duration::from_secs(5));
    }

    /// C10 end to end on one machine: a fake sender speaks the handshake, sends one picture, then
    /// goes silent. The receiver must go `Stalled` (and `connected` false) inside the stall bound,
    /// end the session, reconnect on the fast step, and show the picture from the new session.
    #[test]
    fn a_silent_transport_is_stalled_then_reconnected() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().unwrap().port();
        let accepts: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let seen = accepts.clone();
        // Two sessions, each with one real JPEG record; the first then falls silent.
        std::thread::spawn(move || {
            for i in 0..2u64 {
                let Ok((s, _)) = listener.accept() else {
                    return;
                };
                seen.lock().push(Instant::now());
                std::thread::spawn(move || {
                    let mut s = s;
                    let hello = Hello {
                        proto: protocol::PROTO_VERSION,
                        name: "Fake".into(),
                        width: 64,
                        height: 32,
                        fps: 60,
                        codec: CodecKind::Jpeg,
                        audio: false,
                        encrypted: false,
                    };
                    if protocol::write_raw(&mut s, &serde_json::to_vec(&hello).unwrap()).is_err() {
                        return;
                    }
                    // The receiver's AUTH is the only record it sends unprompted.
                    if protocol::read_raw_limited(&mut s, protocol::MAX_HANDSHAKE).is_err() {
                        return;
                    }
                    let f = VideoFrame::new(64, 32, vec![90u8; 64 * 32 * 4]);
                    let mut enc = codec::JpegEncoder::new().expect("jpeg encoder");
                    let payload = enc.encode(&f, 80, i + 1).expect("encode");
                    let _ = protocol::write_raw(&mut s, &protocol::frame(kind::VIDEO, &payload));
                    // Hold the socket open but silent: the shape of a Wi-Fi drop or a wedged peer.
                    std::thread::sleep(Duration::from_secs(6));
                });
            }
        });

        let r = LinkReceiver::start(
            &format!("127.0.0.1:{port}"),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        // Poll like the compositor does; the picture is only "displayed" when someone takes it.
        let poll = |r: &LinkReceiver| {
            let _ = r.latest_frame();
        };

        assert!(
            wait_until(
                || {
                    poll(&r);
                    r.stats.frames_displayed.load(Ordering::Relaxed) >= 1
                },
                Duration::from_secs(5)
            ),
            "the fake session's picture was never displayed"
        );
        assert_eq!(r.stats.session_state(), LinkSession::Live);
        assert!(r.stats.connected.load(Ordering::Relaxed));

        // Silence: `Stalled` (connected false) must arrive inside the stall bound, well before the
        // 3 s session deadline.
        // The consumer keeps polling throughout: a source nobody draws is idle by design (C5), and
        // this test is about a source that is being drawn.
        let stalled_at = Instant::now();
        assert!(
            wait_until(
                || {
                    poll(&r);
                    r.stats.session_state() == LinkSession::Stalled
                },
                STALL_AFTER + Duration::from_secs(1)
            ),
            "state stayed {:?}",
            r.stats.session_state()
        );
        let stall_latency = stalled_at.elapsed();
        assert!(
            !r.stats.connected.load(Ordering::Relaxed),
            "connected must be false while stalled (the app may not say live)"
        );

        // The session ends and the receiver waits in `Reconnecting` with a countdown.
        assert!(
            wait_until(
                || {
                    poll(&r);
                    r.stats.session_state() == LinkSession::Reconnecting
                },
                SESSION_SILENCE + Duration::from_secs(2)
            ),
            "never went reconnecting: {:?}",
            r.stats.session_state()
        );
        let reconnecting_at = Instant::now();
        let mut saw_retry = 0u32;
        assert!(
            wait_until(
                || {
                    poll(&r);
                    saw_retry = saw_retry.max(r.stats.retry_in_ms());
                    accepts.lock().len() >= 2
                },
                FAST_RETRY + Duration::from_secs(2)
            ),
            "the receiver did not reconnect on the fast step"
        );
        assert!(saw_retry > 0, "retry_in_ms is published while waiting");
        let second_accept = accepts.lock()[1];
        let gap = second_accept.saturating_duration_since(reconnecting_at);
        assert!(
            gap <= Duration::from_millis(1_500),
            "reconnect took {gap:?} after the session ended (stall found after {stall_latency:?})"
        );

        // The new session delivers its picture without waiting for any refresh.
        assert!(
            wait_until(
                || {
                    poll(&r);
                    r.stats.frames_displayed.load(Ordering::Relaxed) >= 2
                        && r.stats.session_state() == LinkSession::Live
                },
                Duration::from_secs(5)
            ),
            "no picture after the reconnect (state {:?})",
            r.stats.session_state()
        );
        assert_eq!(r.stats.reconnects.load(Ordering::Relaxed), 1);
        let reconnect_ms = r.stats.reconnect_ms.load(Ordering::Relaxed);
        assert!(
            reconnect_ms > 0 && reconnect_ms <= 2_000,
            "reconnect latched at {reconnect_ms} ms"
        );
        assert!(
            r.stats.unexpected_disconnects.load(Ordering::Relaxed) == 1,
            "one dead session, one disconnect"
        );
    }

    /// C10: only transport failures get the fast retry. A wrong PIN or a version mismatch retried
    /// four times a second only buries the message (and spends the sender's handshake budget).
    #[test]
    fn only_transport_failures_use_the_fast_retry() {
        use std::io::{Error, ErrorKind};
        let io = |kind| anyhow::Error::new(Error::from(kind));
        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::NotConnected,
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
            ErrorKind::TimedOut,
            ErrorKind::WouldBlock,
        ] {
            assert!(is_transient_failure(&io(kind)), "{kind:?}");
        }
        assert!(is_transient_failure(&anyhow::Error::new(TransportLost(
            Duration::from_secs(3)
        ))));
        assert!(is_transient_failure(&anyhow::Error::new(DecodeStalled)));
        for msg in [
            "\"Gaming PC\" needs a PIN",
            "\"Gaming PC\" runs a different Ferrous Studio version",
            "\"Gaming PC\" announced a picture size this PC can't use",
            "bad handshake",
        ] {
            assert!(
                !is_transient_failure(&anyhow::anyhow!(msg.to_string())),
                "{msg}"
            );
        }
        // A permanent failure starts at the 2 s cap, not at 250 ms.
        assert!(retry_delay(SLOW_ATTEMPT, false, 0) >= Duration::from_secs(2));
    }

    /// L17: the default is below-normal (owner decision 2026-12-08, §14.13); the switch turns it off,
    /// and anything unrecognised keeps the default so a typo cannot change the policy.
    #[test]
    fn the_default_is_below_normal_and_the_switch_turns_it_off() {
        // On by default: unset, empty, and the explicit "on" spellings.
        assert_eq!(priority_from(None), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some("")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some("below")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some(" BELOW ")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some("1")), WorkerPriority::BelowNormal);
        // The switch: normal, 0, off (and any case/whitespace of them).
        assert_eq!(priority_from(Some("normal")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some(" NORMAL ")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("0")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("off")), WorkerPriority::Normal);
        // Junk keeps the default rather than silently opting out.
        assert_eq!(priority_from(Some("belo")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some("2")), WorkerPriority::BelowNormal);
    }

    /// The thread priority this thread is running at, as the OS reports it (`GetThreadPriority`) - the
    /// mechanism's own getter, so a test or a measurement reads what the kernel actually applied.
    #[cfg(windows)]
    fn observed_thread_priority() -> i32 {
        // SAFETY: reads this thread's own priority; no handle to close.
        unsafe {
            windows::Win32::System::Threading::GetThreadPriority(
                windows::Win32::System::Threading::GetCurrentThread(),
            )
        }
    }

    /// The policy is one process-wide atomic, so the tests that change it take turns; otherwise a
    /// parallel test's `force_decode_priority` races this one's workers.
    static PRIORITY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn priority_test_guard() -> std::sync::MutexGuard<'static, ()> {
        PRIORITY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Every worker kind the mechanism claims to cover, as the names the receiver spawns: the JPEG and
    /// lossless decode workers, the orderer/presenter, the FFmpeg-fed hardware decoder and the
    /// in-process one. A test spawns one of each and reads its priority back.
    #[cfg(windows)]
    const WORKER_THREADS: [&str; 5] = [
        "link-decode-0",
        "link-decode-7",
        "link-present",
        "link-stream-dec",
        "link-native-dec",
    ];

    /// Applies the policy on a thread named like a real worker and returns the priority the OS reports.
    #[cfg(windows)]
    fn priority_observed_on(name: &str) -> i32 {
        let name = name.to_string();
        std::thread::Builder::new()
            .name(name)
            .spawn(|| {
                apply_decode_priority();
                observed_thread_priority()
            })
            .expect("the probe thread")
            .join()
            .expect("the probe thread")
    }

    /// L17: with the default on, **every** worker kind really runs below normal - asserted per thread
    /// on the kernel's own reading, not on the policy enum.
    #[cfg(windows)]
    #[test]
    fn every_worker_kind_runs_below_normal_by_default() {
        use windows::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;
        let _serial = priority_test_guard();
        let previous = force_decode_priority(priority_from(None));
        let observed: Vec<(&str, i32)> = WORKER_THREADS
            .iter()
            .map(|n| (*n, priority_observed_on(n)))
            .collect();
        force_decode_priority(previous);
        for (name, priority) in observed {
            assert_eq!(
                priority, THREAD_PRIORITY_BELOW_NORMAL.0,
                "{name} did not apply the default below-normal priority"
            );
        }
    }

    /// The off switch: the same workers keep the priority they inherited (normal in a test process).
    #[cfg(windows)]
    #[test]
    fn the_off_switch_keeps_every_worker_kind_at_normal_priority() {
        use windows::Win32::System::Threading::THREAD_PRIORITY_NORMAL;
        let _serial = priority_test_guard();
        let previous = force_decode_priority(priority_from(Some("normal")));
        let observed: Vec<(&str, i32)> = WORKER_THREADS
            .iter()
            .map(|n| (*n, priority_observed_on(n)))
            .collect();
        force_decode_priority(previous);
        for (name, priority) in observed {
            assert_eq!(
                priority, THREAD_PRIORITY_NORMAL.0,
                "{name} moved although the switch is off"
            );
        }
    }

    /// L17 mechanism: `SetThreadPriority` on the worker thread, not the process. Read back with
    /// `GetThreadPriority` so the test proves the OS saw it.
    #[cfg(windows)]
    #[test]
    fn the_decode_priority_moves_the_worker_thread_not_the_process() {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetPriorityClass, THREAD_PRIORITY_BELOW_NORMAL,
            THREAD_PRIORITY_NORMAL,
        };
        let _serial = priority_test_guard();
        let class_before = unsafe { GetPriorityClass(GetCurrentProcess()) };
        let previous = force_decode_priority(WorkerPriority::Normal);
        let off = priority_observed_on("link-decode-1");
        force_decode_priority(WorkerPriority::BelowNormal);
        let on = priority_observed_on("link-decode-1");
        force_decode_priority(previous);
        assert_eq!(
            off, THREAD_PRIORITY_NORMAL.0,
            "with the policy off the worker keeps its inherited priority"
        );
        assert_eq!(
            on, THREAD_PRIORITY_BELOW_NORMAL.0,
            "with the policy on the worker thread is lowered"
        );
        assert_eq!(
            unsafe { GetPriorityClass(GetCurrentProcess()) },
            class_before,
            "the process priority class is untouched: threads only"
        );
    }

    /// L17, measured: what the default buys and costs on one machine. Four normal-priority spinners
    /// (the encoder/game stand-in) run against one worker thread that carries the policy; the worker's
    /// **share** of the work is measured with the policy off and on. This shows the direction of the
    /// trade - a below-normal worker yields to a normal-priority competitor - which is the property
    /// the default asserts. It is **not** the Link win: the pair's competitor is the encoder, and on
    /// loopback the decoder and the competitor share our own cores, so no p95 movement here is
    /// evidence either way. Prints its numbers and asserts only that the worker ran.
    #[cfg(windows)]
    #[test]
    fn the_below_normal_worker_yields_to_a_normal_priority_competitor() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as O};
        use std::sync::Arc;

        let _serial = priority_test_guard();
        let stop = Arc::new(AtomicBool::new(false));
        // One competitor per core plus the worker: the machine is fully subscribed, so the scheduler
        // must choose between them - which is the only state where thread priority means anything.
        // (On a box with more cores than threads there is no contention at all and this would only
        // show noise.)
        let spinners_count = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .max(4);
        let measure = |policy: WorkerPriority, secs: f64| -> (u64, u64) {
            force_decode_priority(policy);
            stop.store(false, O::Relaxed);
            let started = Arc::new(AtomicBool::new(false));
            // The worker first, so its thread start is never counted as starvation.
            let worker = {
                let (stop, started) = (stop.clone(), started.clone());
                std::thread::Builder::new()
                    .name("link-decode-probe".into())
                    .spawn(move || {
                        // What every real decode worker does at the top of its run.
                        apply_decode_priority();
                        started.store(true, O::Relaxed);
                        let mut n = 0u64;
                        while !stop.load(O::Relaxed) {
                            n += 1;
                            std::hint::black_box(n);
                        }
                        n
                    })
                    .expect("the worker thread")
            };
            while !started.load(O::Relaxed) {
                std::thread::yield_now();
            }
            let competitor = Arc::new(AtomicU64::new(0));
            let mut spinners = Vec::new();
            for _ in 0..spinners_count {
                let (stop, competitor) = (stop.clone(), competitor.clone());
                spinners.push(std::thread::spawn(move || {
                    let mut n = 0u64;
                    while !stop.load(O::Relaxed) {
                        n += 1;
                        std::hint::black_box(n);
                    }
                    competitor.fetch_add(n, O::Relaxed);
                }));
            }
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
            stop.store(true, O::Relaxed);
            let worker = worker.join().expect("the worker thread");
            for spinner in spinners {
                spinner.join().expect("a spinner");
            }
            (worker, competitor.load(O::Relaxed))
        };
        let share = |worker: u64, competitors: u64| -> f64 {
            worker as f64 * 100.0 / (worker + competitors).max(1) as f64
        };
        // One warm-up, so the first arm's thread start-up is not read as a policy effect.
        let _ = measure(WorkerPriority::Normal, 0.2);
        let (off_worker, off_competitor) = measure(WorkerPriority::Normal, 1.0);
        let (on_worker, on_competitor) = measure(WorkerPriority::BelowNormal, 1.0);
        force_decode_priority(priority_from(None));
        let (off_share, on_share) = (
            share(off_worker, off_competitor),
            share(on_worker, on_competitor),
        );
        println!(
            "L17 contention check ({spinners_count} normal-priority spinners + 1 worker on {} threads, \
             1 s per arm):\n  \
             policy off (normal):   worker {off_worker:>12} iterations = {off_share:5.1}% of the work\n  \
             policy on  (default):  worker {on_worker:>12} iterations = {on_share:5.1}% of the work\n  \
             (counts, not seconds: the two arms ran under different machine load; the *share* is the \
             comparison, and it is a direction, not the Link win - see 14.21)",
            std::thread::available_parallelism().map_or(0, |n| n.get())
        );
        assert!(
            on_worker > 0 && off_worker > 0,
            "the worker thread ran in both arms"
        );
    }

    /// §14.12: the cap never leaves [floor, ceiling] for any p95/period, grows with latency and
    /// shrinks with a longer frame period.
    #[test]
    fn the_timeline_cap_covers_the_p95_between_floor_and_ceiling() {
        for period in [0u64, 4_000, 6_944, 8_333, 16_667, 33_333, 100_000] {
            for p95 in [
                0u64,
                1,
                1_000,
                5_000,
                18_000,
                29_000,
                60_000,
                150_000,
                250_000,
                1_000_000,
                u64::MAX,
            ] {
                let cap = timeline_cap_for(p95, period);
                assert!(
                    (TIMELINE_FLOOR..=TIMELINE_CEILING).contains(&cap),
                    "p95 {p95} us / period {period} us -> {cap}"
                );
            }
        }
        // More latency needs more room; a faster display needs more pictures for the same time.
        assert!(timeline_cap_for(60_000, 16_667) > timeline_cap_for(18_000, 16_667));
        assert!(timeline_cap_for(60_000, 16_667) > timeline_cap_for(60_000, 33_333));
        // The documented example: p95 29 ms at 60 fps = ceil(29 * 1.5 / 16.7) + 2 = 5.
        assert_eq!(timeline_cap_for(29_000, 16_667), 5);
        assert_eq!(timeline_cap_for(0, 16_667), TIMELINE_FLOOR);
    }

    /// §14.12 hysteresis: raise at once, lower one frame per tick, with a one-frame dead band so a
    /// p95 sitting on a boundary cannot make the cap flap.
    #[test]
    fn the_timeline_cap_raises_at_once_and_lowers_without_oscillating() {
        assert_eq!(
            timeline_cap_step(4, 10),
            10,
            "a jittery link gets room at once"
        );
        assert_eq!(
            timeline_cap_step(10, 4),
            9,
            "lowering is one frame per tick"
        );
        assert_eq!(timeline_cap_step(5, 5), 5);
        assert_eq!(timeline_cap_step(5, 4), 5, "one frame of dead band");
        // A stable link settles and then stays put.
        let mut cap = TIMELINE_CEILING;
        for _ in 0..64 {
            cap = timeline_cap_step(cap, 5);
        }
        assert_eq!(cap, 6, "settles one frame above the target");
        for _ in 0..32 {
            assert_eq!(timeline_cap_step(cap, 5), cap);
        }
        // A target that wobbles by a frame does not move it.
        for target in [5usize, 6, 5, 6] {
            assert_eq!(timeline_cap_step(cap, target), cap, "target {target}");
        }
    }

    /// §14.12 end to end on the timeline: it starts at the ceiling, and a quiet link's measured p95
    /// walks it down to the sized value and publishes the p95 behind it.
    #[test]
    fn a_quiet_link_tightens_the_ring_from_the_ceiling() {
        let stats = Arc::new(ReceiverStats::default());
        stats.begin_quality(60); // 16 667 µs period
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        assert_eq!(timeline.cap(), TIMELINE_CEILING);
        assert_eq!(
            stats.timeline_cap.load(Ordering::Relaxed) as usize,
            TIMELINE_CEILING,
            "the published cap starts at the memory ceiling"
        );

        // 60 healthy hand-offs: scheduled 25 ms + 4 ms late = 29 ms.
        for i in 0..60u64 {
            let stamp = FrameStamp {
                received_us: i * 16_667,
                decoded_us: i * 16_667 + 2_000,
                due_us: i * 16_667 + 25_000,
                sched_lat_us: 25_000,
                late: false,
                seq: i,
            };
            stats.record_displayed(&stamp, i * 16_667 + 29_000);
        }
        // One adapt tick per call: 40 simulated seconds is enough to walk 32 -> target.
        let mut now = Instant::now();
        for _ in 0..40 {
            now += TIMELINE_ADAPT + Duration::from_millis(1);
            timeline.adapt_cap(now);
        }
        assert_eq!(timeline.cap(), 6, "p95 29 ms -> target 5, settled at 6");
        assert_eq!(stats.timeline_cap.load(Ordering::Relaxed), 6);
        assert_eq!(stats.timeline_cap_p95_us.load(Ordering::Relaxed), 29_000);
    }

    /// The ring clamp reads one process-wide flag (`gpu_frames`), so the tests that set it take turns
    /// - and clear it again on the way out, panic or not.
    static RING_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct GpuPicturesOn(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl GpuPicturesOn {
        fn new() -> Self {
            let guard = RING_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            crate::set_gpu_frames(Some(7));
            Self(guard)
        }
    }

    impl Drop for GpuPicturesOn {
        fn drop(&mut self) {
            crate::set_gpu_frames(None);
        }
    }

    /// §14.20: whatever the ring depth, the cap never leaves the decoder without a slot to publish
    /// into - `cap + 2 ≤ slots`, i.e. `cap ≤ slots - 2` - and the enforced cap follows it.
    #[test]
    fn the_cap_never_exceeds_what_the_ring_can_serve() {
        let _gpu = GpuPicturesOn::new();
        for slots in 2..=16usize {
            let stats = Arc::new(ReceiverStats::default());
            stats.begin_quality(60);
            let mut timeline = Timeline::with_stats(Some(stats.clone()));
            timeline.set_ring_depth(Some(slots));
            let limit = slots.saturating_sub(2).max(1);
            assert_eq!(timeline.cap_limit(), limit, "ring {slots}");
            assert!(
                timeline.cap() <= limit,
                "ring {slots}: enforced cap {} > limit {limit}",
                timeline.cap()
            );
            assert_eq!(
                stats.timeline_cap.load(Ordering::Relaxed) as usize,
                timeline.cap(),
                "the published cap follows the clamp"
            );
            // A large measured p95 cannot lift it above the ring either: adapt ticks only lower it.
            for i in 0..40u64 {
                let stamp = FrameStamp {
                    received_us: 0,
                    decoded_us: 2_000,
                    due_us: 200_000,
                    sched_lat_us: 200_000,
                    late: false,
                    seq: i,
                };
                stats.record_displayed(&stamp, 200_000);
            }
            let mut now = Instant::now();
            for _ in 0..40 {
                now += TIMELINE_ADAPT + Duration::from_millis(1);
                timeline.adapt_cap(now);
            }
            assert!(
                timeline.cap() <= limit,
                "ring {slots}: a 200 ms p95 lifted the cap to {} (limit {limit})",
                timeline.cap()
            );
        }
    }

    /// The clamp only binds when the ring is too small for the link's shape: a ring that can serve the
    /// adaptive cap leaves it exactly where §14.12 puts it (p95 29 ms -> 6).
    #[test]
    fn a_healthy_link_still_reaches_its_normal_depth() {
        let _gpu = GpuPicturesOn::new();
        let sized = |slots: Option<usize>| -> usize {
            let stats = Arc::new(ReceiverStats::default());
            stats.begin_quality(60);
            let mut timeline = Timeline::with_stats(Some(stats.clone()));
            timeline.set_ring_depth(slots);
            for i in 0..60u64 {
                let stamp = FrameStamp {
                    received_us: i * 16_667,
                    decoded_us: i * 16_667 + 2_000,
                    due_us: i * 16_667 + 25_000,
                    sched_lat_us: 25_000,
                    late: false,
                    seq: i,
                };
                stats.record_displayed(&stamp, i * 16_667 + 29_000);
            }
            let mut now = Instant::now();
            for _ in 0..40 {
                now += TIMELINE_ADAPT + Duration::from_millis(1);
                timeline.adapt_cap(now);
            }
            timeline.cap()
        };
        assert_eq!(sized(None), 6, "no ring: the plain adaptive cap");
        assert_eq!(
            sized(Some(8)),
            6,
            "8 slots serve 6: the clamp does not bind"
        );
        assert_eq!(sized(Some(6)), 4, "6 slots serve 4");
        assert_eq!(sized(Some(4)), 2, "4 slots serve 2");
    }

    /// The clamp only applies while the ring is actually pinned: a hardware link whose pictures are
    /// read back into memory holds no shared textures, so it keeps the plain adaptive cap.
    #[test]
    fn the_clamp_waits_until_pictures_are_kept_on_the_gpu() {
        let _serial = RING_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::set_gpu_frames(None);
        let mut timeline = Timeline::with_stats(None);
        timeline.set_ring_depth(Some(4));
        assert_eq!(
            timeline.cap_limit(),
            TIMELINE_CEILING,
            "a hardware link whose pictures are read back pins no slot: no clamp"
        );
    }

    /// The cost of the clamp, made explicit: a burst that would have pinned every slot now loses one
    /// picture (counted) and keeps the timeline inside what the ring can serve.
    #[test]
    fn a_burst_that_would_have_filled_the_ring_drops_one_and_counts_it() {
        let _gpu = GpuPicturesOn::new();
        let burst = |slots: Option<usize>| -> (usize, u64) {
            let stats = Arc::new(ReceiverStats::default());
            stats.begin_quality(60);
            let mut timeline = Timeline::with_stats(Some(stats.clone()));
            timeline.set_ring_depth(slots);
            // A consumer that is drawing the source, so the idle trim does not interfere.
            timeline.last_take_us = Some(timeline.now_us());
            let due = timeline.now_us() + 1_000_000;
            for seq in 0..4u64 {
                timeline.push(
                    due,
                    Some(VideoFrame::new(2, 2, vec![seq as u8; 16])),
                    FrameStamp {
                        received_us: 0,
                        decoded_us: 0,
                        due_us: due,
                        sched_lat_us: 0,
                        late: false,
                        seq,
                    },
                );
            }
            (
                timeline.queue.len() + usize::from(timeline.current.is_some()),
                stats.frames_dropped.load(Ordering::Relaxed),
            )
        };
        // No ring (or a ring that can serve the burst): nothing is lost, four pictures are held.
        assert_eq!(burst(None), (4, 0), "without a ring the burst is all kept");
        assert_eq!(burst(Some(8)), (4, 0), "8 slots serve a 4-picture burst");
        // A 4-slot ring can serve 3 (the one showing plus the one being published): one is lost.
        assert_eq!(
            burst(Some(4)),
            (3, 1),
            "4 slots hold 3 pictures and drop one - the clamp's cost, counted"
        );
    }

    /// L16: one picture's sequence number never arrives (a worker died). The orderer must not wait
    /// for ever: it skips, counts the stall, and the newest waiting picture still comes through.
    #[test]
    fn a_missing_picture_is_skipped_and_counted_not_frozen() {
        let frame = || {
            Some(Decoded {
                seq: 0,
                ts: 0,
                arrived: 0,
                decoded_us: 0,
                frame: Some(VideoFrame::new(2, 2, vec![7u8; 16])),
                repeat: false,
            })
        };
        let mut o = Orderer::new();
        let mut zero = frame().unwrap();
        zero.seq = 0;
        assert_eq!(o.push(zero).len(), 1, "the first picture is in order");
        // Sequence 1 never arrives; 2 and 3 do.
        for seq in [2u64, 3] {
            let mut d = frame().unwrap();
            d.seq = seq;
            assert!(o.push(d).is_empty(), "held behind the missing picture");
        }
        assert_eq!(o.waiting(), 2);
        assert!(
            o.stalled_for(Instant::now()).is_none(),
            "not a stall yet: it has only just happened"
        );
        let later = Instant::now() + ORDERER_STALL + Duration::from_millis(1);
        assert!(o.stalled_for(later).is_some(), "a second is a stall");
        let (skipped, count) = o.skip_ahead();
        assert_eq!((skipped, count), (1, 1), "one sequence number was skipped");
        let out = o.drain();
        assert_eq!(
            out.iter().map(|d| d.seq).collect::<Vec<_>>(),
            vec![2, 3],
            "everything waiting is delivered, in order"
        );
        assert_eq!(o.waiting(), 0);
        // The stream continues normally afterwards.
        let mut four = frame().unwrap();
        four.seq = 4;
        assert_eq!(o.push(four).len(), 1);
    }
}

#[cfg(test)]
mod receive_timing_tests {
    use super::*;
    use crate::timing::FrameStamp;

    /// Two PCs, each with its own 60 a second and the small unevenness every clock has, for ten
    /// minutes. `drift` is how much faster the sender runs, in millionths. Returns how many pictures
    /// were never shown, and the longest run of polls one picture stayed up.
    fn two_clocks(drift: f64, jitter_us: f64) -> (u64, u32) {
        const PERIOD: f64 = 1_000_000.0 / 60.0;
        let mut seed = 7u64;
        let mut wobble = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 2.0 * jitter_us
        };
        let mut timeline = Timeline::new();
        let stamp = FrameStamp::default();
        let (mut sent, mut lost, mut stays, mut longest) = (0u64, 0u64, 0u32, 0u32);
        let mut last: Option<u64> = None;
        for tick in 60..36_000u64 {
            let now = (tick as f64 * PERIOD + wobble()).max(0.0);
            loop {
                let due = 1_000_000.0 + sent as f64 * PERIOD * (1.0 - drift / 1e6) + wobble();
                if due > now + 2.0 * PERIOD {
                    break;
                }
                timeline.push(due as u64, Some(frame()), stamp);
                sent += 1;
            }
            // The landscape and the vertical canvas both ask, one right after the other.
            let first = timeline.take_at(now as u64, false).is_some();
            let seen = timeline.current.as_ref().map(|(_, s)| s.seq);
            timeline.take_at(now as u64 + 900, false);
            assert_eq!(
                seen,
                timeline.current.as_ref().map(|(_, s)| s.seq),
                "one tick, one picture"
            );
            if !first {
                continue;
            }
            match (last, seen) {
                (Some(a), Some(b)) if a == b => stays += 1,
                (Some(a), Some(b)) => {
                    lost += b - a - 1;
                    stays = 1;
                }
                _ => stays = 1,
            }
            longest = longest.max(stays);
            last = seen;
        }
        (lost, longest)
    }

    /// Seen on two PCs on 2027-01-01: every half minute or so, five seconds in which every second or
    /// third picture never appeared. The two clocks drift past each other, and while they are level
    /// two pictures are due in one tick and none in the next.
    #[test]
    fn clocks_that_drift_past_each_other_lose_almost_nothing() {
        for drift in [-80.0, -20.0, 0.0, 20.0, 80.0] {
            let (lost, longest) = two_clocks(drift, 1_500.0);
            // What the clocks differ by is the least that can be lost: a picture too many is a
            // picture too many.
            let least = (drift.max(0.0) / 1e6 * 36_000.0).ceil() as u64;
            println!("drift {drift}: lost {lost}, held {longest}, least {least}");
            assert!(lost <= least + 1, "drift {drift}: lost {lost}");
            assert!(longest <= 2, "drift {drift}: held {longest} ticks");
        }
    }

    /// The pictures a canvas that asks second, `gap_us` after the other one, never sees in two minutes
    /// of a 30 fps video whose pictures come in pairs, as they do when the sender's own frames fall
    /// between them: two new ones, then two messages that nothing changed.
    fn second_canvas(gap_us: u64, turns: bool) -> usize {
        const PERIOD: f64 = 1_000_000.0 / 60.0;
        let mut seed = 11u64;
        let mut wobble = |by: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 2.0 * by
        };
        let mut timeline = Timeline::new();
        let stamp = FrameStamp::default();
        let (mut sent, mut pictures) = (0u64, Vec::new());
        let mut seen = std::collections::BTreeSet::new();
        for tick in 60..7_200u64 {
            let now = tick as f64 * PERIOD + wobble(600.0);
            loop {
                let due = 1_000_000.0 + sent as f64 * PERIOD * (1.0 - 150.0 / 1e6) + wobble(600.0);
                if due > now + 2.0 * PERIOD {
                    break;
                }
                let new = sent % 4 < 2;
                if new {
                    pictures.push(sent);
                }
                timeline.push(due as u64, new.then(frame), stamp);
                sent += 1;
            }
            if turns {
                let before = (
                    timeline.turns(),
                    timeline.current.as_ref().map(|(_, s)| s.seq),
                );
                timeline.next_turn(now as u64);
                let after = (
                    timeline.turns(),
                    timeline.current.as_ref().map(|(_, s)| s.seq),
                );
                assert_eq!(
                    before.0 != after.0,
                    before.1 != after.1,
                    "turns tell of a change"
                );
            }
            timeline.take_at(now as u64 + 50, false);
            let first = timeline.current.as_ref().map(|(_, s)| s.seq);
            timeline.take_at((now + gap_us as f64 + wobble(500.0)) as u64, false);
            let second = timeline.current.as_ref().map(|(_, s)| s.seq);
            if turns {
                assert_eq!(first, second, "one frame, one picture");
            }
            seen.extend(second);
        }
        let last = seen.iter().next_back().copied().unwrap_or(0);
        pictures
            .iter()
            .filter(|p| **p < last && !seen.contains(*p))
            .count()
    }

    /// Seen on 2027-01-01: a vertical recording of a Link lost 15 pictures in two minutes while the
    /// landscape canvas was drawn before it in every frame.
    #[test]
    fn two_canvases_that_ask_apart_both_see_every_picture() {
        for gap in [500, 1_500, 2_500, 4_000, 6_000, 12_000] {
            let (before, now) = (second_canvas(gap, false), second_canvas(gap, true));
            println!("{gap} us apart: {before} lost by asking, {now} with turns");
            assert!(now <= 2, "{gap} us apart: {now} lost");
        }
        assert!(second_canvas(2_500, false) >= 5, "what it used to lose");
    }

    /// A still scene is not drawn, so nobody asks; the picture on screen must not put the Link to sleep.
    #[test]
    fn a_picture_that_is_only_watched_keeps_the_link_awake() {
        let mut timeline = Timeline::new();
        timeline.push(0, Some(frame()), FrameStamp::default());
        assert!(timeline.take_at(1_000, false).is_some());
        for s in 1..10u64 {
            timeline.watched(s * 900_000);
            assert!(!timeline.idle(s * 900_000 + 16_000));
        }
        // Nobody watched for a while: that is hidden, and only showing it again wakes it.
        timeline.watched(20_000_000);
        assert!(timeline.idle(20_000_000));
    }

    fn frame() -> VideoFrame {
        VideoFrame::new(2, 2, vec![17u8; 2 * 2 * 4])
    }

    /// L8: the timeline publishes how many pictures and bytes it is holding, so a soak can assert
    /// the ring's bound instead of inferring it from the process working set.
    #[test]
    fn the_timeline_publishes_its_retained_pictures_and_bytes() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        assert!(timeline.take_due(false).is_none());
        let base = timeline.now_us();
        let per_picture = frame().byte_len() as u64;
        for i in 0..4u64 {
            timeline.push(
                base + 10_000 * i,
                Some(frame()),
                FrameStamp {
                    received_us: base,
                    decoded_us: base,
                    due_us: base,
                    sched_lat_us: 0,
                    late: false,
                    seq: 0,
                },
            );
        }
        assert_eq!(stats.timeline_frames.load(Ordering::Relaxed), 4);
        assert_eq!(
            stats.timeline_bytes.load(Ordering::Relaxed),
            4 * per_picture,
            "four 2x2 BGRA pictures"
        );
        std::thread::sleep(Duration::from_millis(50));
        // One poll takes the newest due picture; the three it superseded are released.
        assert!(timeline.take_due(false).is_some());
        assert_eq!(stats.timeline_frames.load(Ordering::Relaxed), 1);
        assert_eq!(stats.timeline_bytes.load(Ordering::Relaxed), per_picture);
        // A disconnect releases even that one.
        timeline.clear();
        assert_eq!(stats.timeline_frames.load(Ordering::Relaxed), 0);
        assert_eq!(stats.timeline_bytes.load(Ordering::Relaxed), 0);
    }

    /// L8: an idle source keeps one picture, and the gauge says so (the C5 memory bound).
    #[test]
    fn an_idle_timeline_publishes_one_picture() {
        let stats = Arc::new(ReceiverStats::default());
        let mut timeline = Timeline::with_stats(Some(stats.clone()));
        let base = timeline.now_us();
        for _ in 0..10u64 {
            timeline.push(
                base,
                Some(frame()),
                FrameStamp {
                    received_us: base,
                    decoded_us: base,
                    due_us: base,
                    sched_lat_us: 0,
                    late: false,
                    seq: 0,
                },
            );
        }
        // No poll for longer than IDLE_AFTER_US is simulated by the timeline's own clock: it is
        // idle from construction here, so every push trims to the newest picture.
        assert_eq!(stats.timeline_frames.load(Ordering::Relaxed), 1);
        assert_eq!(
            stats.timeline_bytes.load(Ordering::Relaxed),
            frame().byte_len() as u64
        );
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

        // A new picture has a new serial: the counter stops moving. Within a tick it would have to
        // wait (see `pictures_due`).
        std::thread::sleep(Duration::from_millis(3));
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

    /// AUDIT-LINK-FULL L5: "late" must mean "missed its slot", not "the consumer's poll phase put it
    /// a few ms after `due`". The old fixed 5 ms threshold was below one 60 Hz tick, so ~70 % of a
    /// healthy link's pictures counted as late and the counter could not gate anything.
    #[test]
    fn late_means_missing_a_slot_not_the_poll_phase() {
        let stats = ReceiverStats::default();
        stats.begin_quality(60);
        let due = 100_000u64;
        let stamp = |late| FrameStamp {
            received_us: 90_000,
            decoded_us: 95_000,
            due_us: due,
            sched_lat_us: 20_000,
            late,
            seq: 0,
        };
        // A consumer polls somewhere inside [0, one period): never late, at any rate.
        for age in [0, 4_000, 8_300, 16_000] {
            stats.record_displayed(&stamp(false), due + age);
        }
        assert_eq!(
            stats.frames_late.load(Ordering::Relaxed),
            0,
            "the poll phase is not lateness (period {} µs)",
            stats.frame_period_us()
        );
        // A picture handed over a whole slot after its due time did miss it.
        stats.record_displayed(&stamp(false), due + 16_667 + 5_000 + 1);
        assert_eq!(stats.frames_late.load(Ordering::Relaxed), 1);
        // The pacer's own flag (decode finished after `due`) still counts, however early it is shown.
        stats.record_displayed(&stamp(true), due);
        assert_eq!(stats.frames_late.load(Ordering::Relaxed), 2);
        // The same rule at 240 Hz: one 240 Hz period still fits, three do not.
        stats.begin_quality(240);
        assert_eq!(stats.frame_period_us(), 4_166);
        stats.record_displayed(&stamp(false), due + 4_100);
        stats.record_displayed(&stamp(false), due + 4_166 * 3);
        assert_eq!(stats.frames_late.load(Ordering::Relaxed), 3);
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
        // Longer than the half frame a picture may be kept waiting.
        std::thread::sleep(Duration::from_millis(10));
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

    /// §14.14: the hold covers the measured spread above the video delay, never more, and a
    /// *constant* offset never reaches it (it is absorbed by the pacer's sliding-minimum base).
    #[test]
    fn the_audio_hold_covers_jitter_above_the_video_delay() {
        let period = 16_667;
        // Clean link: 1-2 ms of jitter is under the video's own delay -> no extra hold.
        assert_eq!(audio_hold_for(0, period), 0);
        assert_eq!(audio_hold_for(2_000, period), 0);
        // 30 ms of spread: hold the deficit, plus the slack.
        assert_eq!(audio_hold_for(30_000, period), 30_000 + 5_000 - period);
        // A 120 ms burst is clamped: A/V sync is not traded away beyond the ceiling.
        assert_eq!(audio_hold_for(120_000, period), AUDIO_HOLD_MAX_US);
        assert_eq!(audio_hold_for(30_000, 0), 35_000);
        // Monotone in jitter, never above the ceiling.
        let mut previous = 0;
        for jitter in (0..=200_000).step_by(5_000) {
            let hold = audio_hold_for(jitter, period);
            assert!(hold <= AUDIO_HOLD_MAX_US);
            assert!(hold >= previous, "{jitter}");
            previous = hold;
        }
    }

    /// Hysteresis: raise at once, lower 5 ms per tick, one-frame-ish dead band.
    #[test]
    fn the_audio_hold_raises_at_once_and_lowers_slowly() {
        assert_eq!(audio_hold_step(0, 18_000), 18_000);
        assert_eq!(audio_hold_step(18_000, 0), 13_000);
        assert_eq!(audio_hold_step(5_000, 3_000), 5_000, "inside the dead band");
        let mut hold = 0;
        for _ in 0..40 {
            hold = audio_hold_step(hold, 20_000);
        }
        assert_eq!(hold, 20_000, "raised at once and stays");
        for _ in 0..40 {
            hold = audio_hold_step(hold, 0);
        }
        assert!(
            hold <= AUDIO_HOLD_STEP_DOWN_US,
            "walked down to the target band"
        );
    }

    /// The window measures spacing deviation, so a constant transit (a fixed 40 ms offset, or the two
    /// machines' clocks differing) is not jitter; an alternating delay is.
    #[test]
    fn the_audio_jitter_window_ignores_a_constant_transit() {
        let mut jitter = AudioJitter::default();
        for i in 0..64u64 {
            jitter.record(i * 10_000, i * 10_000 + 40_000);
        }
        assert_eq!(
            jitter.p95_us(),
            Some(0),
            "a permanent 40 ms offset is not jitter"
        );

        let mut bursty = AudioJitter::default();
        for i in 0..64u64 {
            let arrival = i * 10_000 + if i % 2 == 0 { 0 } else { 30_000 };
            bursty.record(i * 10_000, arrival);
        }
        let p95 = bursty.p95_us().expect("samples");
        assert!((25_000..=30_000).contains(&p95), "p95 {p95}");

        // A duplicate timestamp contributes nothing rather than dividing by zero.
        let mut dup = AudioJitter::default();
        dup.record(10_000, 10_000);
        assert_eq!(dup.record(10_000, 10_010), None);
    }

    /// The scheduled A/V offset is exactly the extra hold, and it does not grow with the timeline:
    /// with the same mapping, audio for `ts` is `hold` later than the picture for `ts`, always.
    #[test]
    fn the_av_offset_is_the_extra_hold_and_does_not_drift() {
        let (base, delay, hold) = (5_000i64, 16_667i64, 18_333u64);
        let first = audio_due_us(1_000_000, base, delay, hold) as i64;
        let picture = 1_000_000 + base + delay;
        assert_eq!(first - picture, hold as i64);
        // Ten minutes of timestamps later, the same offset.
        for minute in 0..10 {
            let ts = 1_000_000 + minute * 60 * 1_000_000;
            let audio = audio_due_us(ts, base, delay, hold) as i64;
            assert_eq!(audio - (ts as i64 + base + delay), hold as i64);
        }
        // And the hold is bounded, so the offset is inside the documented tolerance.
        assert!(hold <= AUDIO_HOLD_MAX_US);
        // Without a hold, audio rides the picture exactly (the loopback shape).
        assert_eq!(audio_due_us(1_000_000, base, delay, 0) as i64, picture);
    }

    /// §14.14 drift arithmetic: 90 ms of queue growth over 30 minutes is 50 ppm, and the 400 ms
    /// budget buys 2.2 hours at that rate.
    #[test]
    fn the_drift_arithmetic_matches_the_queue_slope() {
        let ppm = drift_ppm(90_000, 30 * 60 * 1_000_000);
        assert!((ppm - 50.0).abs() < 0.001, "{ppm}");
        let fill = time_to_fill(50.0, AUDIO_QUEUE_MAX_SPAN_US).expect("non-zero drift");
        assert!((fill.as_secs_f64() - 8_000.0).abs() < 1.0, "{:?}", fill);
        assert_eq!(drift_ppm(0, 30 * 60 * 1_000_000), 0.0);
        assert_eq!(time_to_fill(0.0, AUDIO_QUEUE_MAX_SPAN_US), None);
        assert_eq!(drift_ppm(5_000, 0), 0.0, "no elapsed time is not a rate");
    }

    /// A 120 ms starvation is a counted underrun with a deliberate **silence** policy: nothing is
    /// repeated or stretched, the next chunk plays on its own schedule, and the gap is reported.
    #[test]
    fn a_gap_underruns_counts_silence_and_resumes_without_repeating() {
        let heard: Arc<Mutex<Vec<usize>>> = Arc::default();
        let h = heard.clone();
        let sink: AudioSink = Arc::new(move |s: &[f32]| h.lock().push(s.len()));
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
        // Five 20 ms chunks, already due: they play into the mixer.
        for i in 0..5u64 {
            delay.push(&audio_payload(now + i * 20_000, 960, 0.2), now);
        }
        std::thread::sleep(Duration::from_millis(150));
        let played_before = stats.audio_chunks_played.load(Ordering::Relaxed);
        assert!(played_before >= 5, "played {played_before}");
        // Stay silent for 120 ms: the sink is starved, which is an underrun.
        std::thread::sleep(Duration::from_millis(120));
        assert!(
            stats.audio_underruns.load(Ordering::Relaxed) >= 1,
            "a 120 ms starvation must be counted"
        );
        // Audio comes back: it plays on its own schedule, closing the gap in the counter.
        for i in 0..5u64 {
            delay.push(&audio_payload(now + 400_000 + i * 20_000, 960, 0.2), now);
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            stats.audio_silence_ms.load(Ordering::Relaxed) >= 50,
            "the silence length is reported ({} ms)",
            stats.audio_silence_ms.load(Ordering::Relaxed)
        );
        assert!(
            stats.audio_chunks_played.load(Ordering::Relaxed) > played_before,
            "audio resumed"
        );
        // Nothing was invented to fill the hole: every played sample came from a pushed chunk.
        let total: usize = heard.lock().iter().sum();
        assert_eq!(total, 10 * 960, "5 + 5 chunks, no repeats");
    }

    /// A duplicate / out-of-order timestamp is not fatal: it is due in the past, plays immediately,
    /// and is counted as a late chunk (never as a drop).
    #[test]
    fn a_duplicate_or_old_timestamp_is_counted_late_not_dropped() {
        let sink: AudioSink = Arc::new(|_: &[f32]| {});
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
        // Let the clock's epoch be old enough to express "a timestamp in the past".
        std::thread::sleep(Duration::from_millis(5));
        let now = clock.now_us();
        delay.push(&audio_payload(now + 40_000, 960, 0.2), now);
        // Older timestamp (a replayed/duplicated chunk): due in the past, plays now.
        delay.push(&audio_payload(now - 1_000, 960, 0.2), now);
        assert_eq!(stats.audio_chunks_received.load(Ordering::Relaxed), 2);
        assert_eq!(
            stats.audio_late_chunks.load(Ordering::Relaxed),
            1,
            "the old chunk is late, not dropped"
        );
        assert_eq!(stats.audio_chunks_dropped.load(Ordering::Relaxed), 0);
    }

    /// The queue depth is published while audio waits and drops back to zero after it plays.
    #[test]
    fn the_audio_buffer_depth_is_published() {
        let sink: AudioSink = Arc::new(|_: &[f32]| {});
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
        // Chunks due over the next 100 ms: the queue holds them.
        for i in 1..=5u64 {
            delay.push(&audio_payload(now + i * 20_000, 960, 0.2), now);
        }
        let depth = stats.audio_buffer_ms.load(Ordering::Relaxed);
        assert!(depth >= 40, "five 10 ms chunks queued: got {depth} ms");
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(
            stats.audio_buffer_ms.load(Ordering::Relaxed),
            0,
            "played: nothing waits"
        );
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

    /// L6: the batch handed to the mixer never exceeds what it can hold (60 ms), and what was cut
    /// is counted, so a post-stall gap is attributable instead of silent.
    #[test]
    fn a_post_stall_batch_is_cut_to_what_the_mixer_holds_and_counted() {
        let calls: Arc<Mutex<Vec<usize>>> = Arc::default();
        let open = Arc::new(AtomicBool::new(false));
        let (calls_sink, open_sink) = (calls.clone(), open.clone());
        let sink: AudioSink = Arc::new(move |s: &[f32]| {
            calls_sink.lock().push(s.len());
            // Park the release thread on the first chunk so the rest queue up behind it.
            while !open_sink.load(Ordering::Relaxed) {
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
        delay.push(&audio_payload(now, 960, 0.25), now);
        std::thread::sleep(Duration::from_millis(40));
        // A 300 ms stall's worth of audio, all "due now" when the sink comes back.
        for _ in 0..30 {
            delay.push(&audio_payload(now, 960, 0.25), now);
        }
        open.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        let calls = calls.lock();
        let longest = calls.iter().copied().max().unwrap_or(0);
        assert!(
            longest <= AUDIO_BATCH_MAX_SAMPLES,
            "the sink got {longest} samples in one call (cap {AUDIO_BATCH_MAX_SAMPLES})"
        );
        let cut = stats.audio_samples_cut.load(Ordering::Relaxed);
        assert!(
            cut > 0,
            "the cut batch must be counted, not silently trimmed"
        );
        let dropped = stats.audio_chunks_dropped.load(Ordering::Relaxed);
        assert!(dropped > 0, "the cut chunks are chunks dropped");
        assert_eq!(
            cut,
            dropped * 960,
            "every cut chunk is a 10 ms chunk here: {cut} samples / {dropped} chunks"
        );
    }

    #[test]
    fn trim_batch_keeps_the_newest_sixty_milliseconds() {
        let chunk = |i: u64| AudioChunk {
            due_us: 1_000_000 + i * 10_000,
            samples: vec![0.0; 960],
        };
        let mut due: Vec<AudioChunk> = (0..20).map(chunk).collect();
        let (chunks, samples) = trim_batch(&mut due);
        assert_eq!((chunks, samples), (14, 14 * 960), "20 × 10 ms → keep 6");
        assert_eq!(due.len(), 6);
        assert_eq!(due[0].due_us, 1_000_000 + 14 * 10_000, "the newest six");
        // Already small enough: nothing cut.
        let mut due: Vec<AudioChunk> = (0..3).map(chunk).collect();
        assert_eq!(trim_batch(&mut due), (0, 0));
        assert_eq!(due.len(), 3);
        // One oversized chunk is still played (better than silence), not counted as cut.
        let mut due = vec![AudioChunk {
            due_us: 0,
            samples: vec![0.0; AUDIO_BATCH_MAX_SAMPLES * 2],
        }];
        assert_eq!(trim_batch(&mut due), (0, 0));
        assert_eq!(due.len(), 1);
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
    fn twelve_failed_handshakes_per_window_then_a_refusal_with_advice() {
        let limiter = HandshakeLimiter::new();
        let peer = ip(0);
        let now = Instant::now();
        for _ in 0..HANDSHAKE_LIMIT {
            assert!(
                limiter.check_at(peer, now).is_ok(),
                "under the limit while the failures accumulate"
            );
            limiter.failed_at(peer, now);
        }
        let refused = limiter
            .check_at(peer, now)
            .expect_err("the 13th attempt must be refused");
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

    /// AUDIT-LINK-FULL L4: a receiver that reconnects quickly on a correct PIN must never spend the
    /// budget — a completed handshake is not an attempt. This is what lets C10 retry every 250 ms
    /// without a self-lockout.
    #[test]
    fn successful_handshakes_never_spend_the_budget() {
        let limiter = HandshakeLimiter::new();
        let peer = ip(0);
        let now = Instant::now();
        // Five reconnects a second for a minute, each one completing: 300 check+success pairs, five
        // times the per-window limit, all inside overlapping windows.
        for i in 0..300u32 {
            let t = now + Duration::from_millis(u64::from(i) * 200);
            assert!(limiter.check_at(peer, t).is_ok(), "attempt {i}");
        }
        assert_eq!(
            limiter.tracked(),
            0,
            "a peer that only succeeds is not tracked"
        );
        // A failure still counts, and enough of them still lock the address out.
        limiter.failed_at(peer, now);
        assert_eq!(limiter.tracked(), 1);
        for _ in 1..HANDSHAKE_LIMIT {
            limiter.failed_at(peer, now);
        }
        assert!(limiter.check_at(peer, now).is_err());
    }

    #[test]
    fn tracked_addresses_are_capped() {
        let limiter = HandshakeLimiter::new();
        let now = Instant::now();
        for i in 0..(HANDSHAKE_MAX_IPS as u32 + 20) {
            assert!(limiter
                .check_at(ip(i), now + Duration::from_millis(u64::from(i)))
                .is_ok());
            limiter.failed_at(ip(i), now + Duration::from_millis(u64::from(i)));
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

/// C11 on the receive path: the record body the read already owns is the one the decoder reads, and
/// the allocation is reused instead of one per message.
#[cfg(test)]
mod record_buffer_tests {
    use super::*;
    use crate::codec::{JpegEncoder, LosslessEncoder};

    fn pattern(w: u32, h: u32, shift: u32) -> VideoFrame {
        let mut d = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                d[i] = ((x + shift) * 3) as u8;
                d[i + 1] = (y * 5) as u8;
                d[i + 2] = 128;
                d[i + 3] = if x < 7 { 0 } else { 255 };
            }
        }
        VideoFrame::new(w, h, d)
    }

    fn read_one(framed: &mut FrameReader, wire: &mut &[u8]) -> Vec<u8> {
        let stop = AtomicBool::new(false);
        framed
            .next(
                wire,
                protocol::MAX_MESSAGE,
                &stop,
                Instant::now() + Duration::from_secs(30),
            )
            .expect("read")
            .expect("a whole record")
    }

    /// The decoder reads the payload **inside the record body the read owns** (skipping the kind
    /// byte), and the picture is exactly what the old `payload.to_vec()` path produced — for both
    /// codecs on the worker's real path (`decode_record`).
    #[test]
    fn a_picture_decoded_from_the_moved_body_matches_the_copied_path() {
        let frame = pattern(128, 72, 5);
        let jpeg_payload = JpegEncoder::new().unwrap().encode(&frame, 90, 42).unwrap();
        let lossless_payload = LosslessEncoder::default().encode(&frame, 43, true).0;

        for (codec_kind, payload, ts) in [
            (CodecKind::Jpeg, &jpeg_payload, 42u64),
            (CodecKind::Lossless, &lossless_payload, 43u64),
        ] {
            let record = protocol::frame(kind::VIDEO, payload);

            // The old path: copy the payload out of the body first, then decode the copy.
            let copied = record[1..].to_vec();
            let (_, w, h, data) = codec::parse_header(&copied).expect("header");
            let old = match codec_kind {
                CodecKind::Jpeg => codec::JpegDecoder::new().unwrap().decode(data, w, h),
                _ => LosslessDecoder::default().decode(data, w, h),
            }
            .expect("the copied path decodes");

            // The new path: the whole body is the job, the decoder skips the kind byte.
            let (got_ts, decoded) = decode_record(
                &record,
                codec_kind,
                &mut codec::JpegDecoder::new().ok(),
                &mut LosslessDecoder::default(),
                false,
            );
            let got = decoded.expect("the moved path decodes");
            assert_eq!(got_ts, ts, "{codec_kind:?}");
            assert_eq!(got.data, old.data, "{codec_kind:?}: identical pixels");
            if codec_kind == CodecKind::Lossless {
                assert_eq!(got.data, frame.data, "lossless stays byte-exact");
            }
        }
    }

    /// One body buffer carries every record: the capacity is constant and the reader stops creating
    /// buffers after the first, which is what makes the per-frame allocation disappear.
    #[test]
    fn one_body_buffer_reads_many_records() {
        let body = vec![7u8; 48 * 1024];
        let mut wire = Vec::new();
        for _ in 0..64 {
            protocol::write_raw(&mut wire, &body).unwrap();
        }
        let mut cursor = wire.as_slice();
        let mut framed = FrameReader::with_pool(BodyPool::new());
        let mut capacities = Vec::new();
        for i in 0..64 {
            let got = read_one(&mut framed, &mut cursor);
            assert_eq!(got, body, "record {i} arrives intact");
            capacities.push(got.capacity());
            // Exactly what the session does with a record it consumed without a decode job.
            framed.recycle(got);
        }
        assert_eq!(
            framed.bodies_created(),
            1,
            "one body buffer for 64 records (capacity {capacities:?})"
        );
        assert!(
            capacities.iter().all(|&c| c == capacities[0]),
            "capacity is reused, not regrown: {capacities:?}"
        );
    }

    /// The body's length is only ever *grown* to the record size: a shorter record must come back
    /// exactly as long as the wire said, with no stale tail from the previous, longer one. That is
    /// what lets the reader skip the per-record zero-fill (it no longer `clear()`s the buffer).
    #[test]
    fn the_body_length_is_exactly_what_the_wire_said() {
        // Descending then ascending, so both the `truncate` and the `resize` branch run.
        let sizes = [8192usize, 4096, 7, 64, 8192, 1, 5000];
        let bodies: Vec<Vec<u8>> = sizes
            .iter()
            .map(|n| (0..*n).map(|i| (i % 251) as u8).collect())
            .collect();
        let mut wire = Vec::new();
        for b in &bodies {
            protocol::write_raw(&mut wire, b).unwrap();
        }
        let mut cursor = wire.as_slice();
        let mut framed = FrameReader::with_pool(BodyPool::new());
        for (i, want) in bodies.iter().enumerate() {
            let got = read_one(&mut framed, &mut cursor);
            assert_eq!(
                got.len(),
                want.len(),
                "record {i} is exactly {} bytes",
                want.len()
            );
            assert_eq!(&got[..], &want[..], "record {i} is byte-identical");
            framed.recycle(got);
        }
        assert_eq!(
            framed.bodies_created(),
            1,
            "one buffer carried every record, without a per-record zero-fill"
        );
    }

    /// A queued job owns its body, so the reader cannot be reading into it: the next record lands in
    /// a different buffer and the queued picture's bytes stay exactly what came off the wire. This is
    /// the case an `Arc` would be for — the pool *moves* buffers instead of sharing them, so a plain
    /// `Vec` is enough and the decode cannot see a half-overwritten record.
    #[test]
    fn a_queued_body_keeps_its_bytes_after_the_reader_moves_on() {
        let frame = pattern(96, 64, 3);
        let payload = JpegEncoder::new().unwrap().encode(&frame, 90, 5).unwrap();
        let first = protocol::frame(kind::VIDEO, &payload);
        let second = protocol::frame(kind::AUDIO, &[1u8; 4096]);
        let mut wire = Vec::new();
        protocol::write_raw(&mut wire, &first).unwrap();
        protocol::write_raw(&mut wire, &second).unwrap();
        let mut cursor = wire.as_slice();
        let mut framed = FrameReader::with_pool(BodyPool::new());

        // The job the reader hands to a decoder: it owns this buffer from here on.
        let job = read_one(&mut framed, &mut cursor);
        // The reader moves on. The pool is empty (the job holds the only buffer), so this record is
        // read into a different allocation.
        let following = read_one(&mut framed, &mut cursor);
        assert_eq!(following, second);
        assert_ne!(
            job.as_ptr(),
            following.as_ptr(),
            "the reader read the next record into the queued body"
        );
        // The queued picture is still exactly what came off the wire, and still decodes.
        assert_eq!(job, first, "a queued body is not overwritten");
        let (ts, decoded) = decode_record(
            &job,
            CodecKind::Jpeg,
            &mut codec::JpegDecoder::new().ok(),
            &mut LosslessDecoder::default(),
            false,
        );
        assert_eq!(ts, 5, "the sender's dispatch stamp survives");
        let got = decoded.expect("the queued picture still decodes");
        assert_eq!((got.width, got.height), (96, 64));
        let (_, w, h, data) = codec::parse_header(&first[1..]).unwrap();
        let reference = codec::JpegDecoder::new()
            .unwrap()
            .decode(data, w, h)
            .unwrap();
        assert_eq!(
            got.data, reference.data,
            "the same picture as a fresh decode"
        );
    }
}

/// C5(b): the receive-side idle gate — the skip, the resume, and the keyframe wait.
#[cfg(test)]
mod idle_gate_tests {
    use super::*;

    /// A timeline that nobody has polled is idle, and one poll takes it out of idle. This is the
    /// threshold the gate shares with the ring trim, so the CPU and memory decisions agree.
    #[test]
    fn the_gate_follows_the_same_threshold_as_the_ring() {
        let mut timeline = Timeline::new();
        timeline.last_take_us = None; // never polled: idle
        assert!(timeline.trim_idle(), "an undrawn source is idle at once");
        timeline.take_due(false); // a poll: drawn
        assert!(!timeline.trim_idle(), "a polled source is not idle");
        assert!(!timeline.idle(timeline.now_us()));

        // The same shutdown applies to a chained codec once the threshold passes.
        timeline.last_take_us = Some(timeline.now_us().saturating_sub(IDLE_AFTER_US + 1));
        let mut gate = IdleGate::default();
        let now = Instant::now();
        assert_eq!(gate.step(true, true, false, now), Step::Skip);
    }

    /// A JPEG is independent: the first picture after a resume decodes, with no keyframe wait.
    #[test]
    fn a_jpeg_resumes_on_the_very_next_picture() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.step(true, false, false, t0), Step::Skip);
        assert_eq!(gate.step(false, false, false, t0), Step::Decode);
        assert!(!gate.key_wait_expired(t0 + KEY_WAIT_MAX * 2));
    }

    /// A lossless chain does not: after a resume every delta is dropped (decoding one against a
    /// stale reference would paint garbage) and the sender is asked for a keyframe, at most once per
    /// [`WANT_KEY_EVERY`]. The keyframe itself decodes and ends the wait.
    #[test]
    fn a_lossless_chain_waits_for_a_keyframe_and_asks_for_one() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.step(true, true, false, t0), Step::Skip, "idle");
        // The consumer is back, but the picture on the wire is a delta: drop it and ask.
        assert_eq!(gate.step(false, true, false, t0), Step::SkipAndAsk);
        // Deltas keep arriving: they are dropped, and the ask is rate-limited.
        assert_eq!(
            gate.step(false, true, false, t0 + WANT_KEY_EVERY / 2),
            Step::Skip
        );
        assert_eq!(
            gate.step(false, true, false, t0 + WANT_KEY_EVERY),
            Step::SkipAndAsk,
            "asked again after the interval"
        );
        // The keyframe: decode it, and the gate is open for the deltas that follow.
        assert_eq!(
            gate.step(false, true, true, t0 + WANT_KEY_EVERY),
            Step::Decode
        );
        assert_eq!(
            gate.step(false, true, false, t0 + WANT_KEY_EVERY),
            Step::Decode,
            "the chain is intact again"
        );
        assert!(!gate.key_wait_expired(t0 + KEY_WAIT_MAX));
    }

    /// The scene changed while nobody looked here, and came to rest: the sender only says "unchanged",
    /// about a picture this side never had. It is asked for that picture, whatever the codec.
    #[test]
    fn unchanged_is_not_enough_after_a_missed_picture() {
        for chained in [false, true] {
            let mut gate = IdleGate::default();
            let t0 = Instant::now();
            assert!(!gate.repeat(false, chained, t0), "nothing was missed");
            assert_eq!(gate.step(true, chained, false, t0), Step::Skip);
            assert!(!gate.repeat(true, chained, t0), "still not drawn");
            assert!(gate.repeat(false, chained, t0));
            assert!(!gate.repeat(false, chained, t0 + WANT_KEY_EVERY / 2));
            assert_eq!(gate.step(false, chained, true, t0), Step::Decode);
            assert!(!gate.repeat(false, chained, t0 + WANT_KEY_EVERY * 2));
        }
    }

    /// An encoded stream goes on from a keyframe after a pause, and one is asked for.
    #[test]
    fn a_video_stream_resumes_on_a_keyframe() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        let no = || false;
        assert_eq!(gate.stream(false, no, t0), Step::Decode);
        assert_eq!(gate.stream(true, no, t0), Step::Skip);
        assert_eq!(gate.stream(false, no, t0), Step::SkipAndAsk);
        assert_eq!(gate.stream(false, no, t0), Step::Skip);
        assert!(gate.key_wait_expired(t0 + KEY_WAIT_MAX * 2));
        assert_eq!(gate.stream(false, || true, t0), Step::Decode);
        assert_eq!(gate.stream(false, no, t0), Step::Decode);
    }

    /// One picture that could not be read stops the chain until the next keyframe.
    #[test]
    fn a_broken_chain_asks_for_a_keyframe() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.step(false, true, false, t0), Step::Decode);
        gate.chain_broke(t0);
        assert_eq!(gate.step(false, true, false, t0), Step::SkipAndAsk);
        gate.chain_broke(t0);
        assert_eq!(gate.step(false, true, false, t0), Step::Skip, "asked once");
        assert_eq!(gate.step(false, true, true, t0), Step::Decode);
        assert_eq!(gate.step(false, true, false, t0), Step::Decode);
    }

    /// A keyframe can also arrive on its own (the encoder starts one every 120 pictures), and a
    /// second idle period arms the gate again.
    #[test]
    fn the_gate_rearms_after_every_idle_period() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.step(true, true, false, t0), Step::Skip);
        assert_eq!(
            gate.step(false, true, true, t0),
            Step::Decode,
            "natural key"
        );
        assert_eq!(gate.step(false, true, false, t0), Step::Decode);
        // Idle again: the chain is broken again.
        assert_eq!(gate.step(true, true, false, t0), Step::Skip);
        assert_eq!(
            gate.step(false, true, false, t0 + Duration::from_secs(1)),
            Step::SkipAndAsk,
            "a second pause asks again immediately"
        );
    }

    /// Past [`KEY_WAIT_MAX`] the recovery is a reconnect (which forces a keyframe on the join path),
    /// not a frozen picture. Going back to idle cancels the wait: there is nothing to resume.
    #[test]
    fn a_keyframe_that_never_comes_falls_back_to_a_reconnect() {
        let mut gate = IdleGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.step(true, true, false, t0), Step::Skip);
        assert_eq!(gate.step(false, true, false, t0), Step::SkipAndAsk);
        assert!(!gate.key_wait_expired(t0 + KEY_WAIT_MAX / 2));
        assert!(gate.key_wait_expired(t0 + KEY_WAIT_MAX + Duration::from_millis(1)));

        // Idling again clears it: a source nobody draws does not need a keyframe.
        let mut gate = IdleGate::default();
        assert_eq!(gate.step(true, true, false, t0), Step::Skip);
        assert_eq!(gate.step(false, true, false, t0), Step::SkipAndAsk);
        assert_eq!(gate.step(true, true, false, t0), Step::Skip);
        assert!(!gate.key_wait_expired(t0 + KEY_WAIT_MAX * 4));
    }

    /// The wait is longer than the encoder's own 120-picture keyframe interval, so a peer that
    /// ignores `WANT_KEY` still recovers without a reconnect at 60 fps.
    #[test]
    fn the_key_wait_covers_the_encoders_own_keyframe_interval() {
        let natural = Duration::from_micros(120 * 16_667);
        assert!(
            KEY_WAIT_MAX > natural,
            "KEY_WAIT_MAX {KEY_WAIT_MAX:?} must exceed the natural {natural:?}"
        );
        assert!(WANT_KEY_EVERY < KEY_WAIT_MAX);
    }
}

/// C5(b) end to end: a **lossless** link idles exactly like a JPEG one — records keep arriving and
/// none is decoded — and resumes on a keyframe it asked for, with the chain intact.
#[cfg(test)]
mod idle_link_tests {
    use super::*;
    use crate::sender::{LinkSender, SenderConfig};
    use ferrous_core::LinkCodec;
    use std::path::PathBuf;

    /// A deterministic picture per marker byte, so a decoded frame can be rebuilt and compared
    /// byte-for-byte (lossless is exact; a delta applied to a stale reference would not match).
    fn picture(marker: u8) -> VideoFrame {
        let (w, h) = (320u32, 180u32);
        let mut d = vec![0u8; (w * h * 4) as usize];
        for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[marker, (i % 251) as u8, (i / 320) as u8, 255]);
        }
        VideoFrame::new(w, h, d)
    }

    /// One frame period's wait: the loops below own the pushes, this only spaces them.
    fn tick(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    #[test]
    fn a_lossless_link_idles_then_resumes_on_a_keyframe() {
        let s = LinkSender::start(SenderConfig {
            name: "Idle".into(),
            codec: LinkCodec::Lossless,
            width: 320,
            height: 180,
            fps: 30,
            port: 0,
            pin: String::new(),
            audio: false,
            ffmpeg: PathBuf::from("ffmpeg"),
            external_stream: false,
        })
        .unwrap();
        let r = LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );

        // The three counters the gate's evidence rests on.
        let counters = || {
            (
                r.stats.frames_decoded.load(Ordering::Relaxed),
                r.stats.frames_received.load(Ordering::Relaxed),
                r.stats.frames_idle_skipped.load(Ordering::Relaxed),
            )
        };

        // Drawn: push and poll until a picture arrives. Every budget in this test is a bound on a
        // starved box's *failure* path, never a measured quantity: the assertions are on counters,
        // not on a wall-clock window.
        let mut first = None;
        let end = Instant::now() + Duration::from_secs(10);
        let mut i = 0u32;
        while Instant::now() < end && first.is_none() {
            s.push_frame(&picture(40 + (i % 8) as u8));
            tick(33);
            first = r.latest_frame();
            i += 1;
        }
        let first = first.expect("no picture while drawn");
        assert_eq!(first.data.len(), 320 * 180 * 4);
        // Keep the consumer "here" for a few polls so the idle clock is fresh.
        for _ in 0..10 {
            s.push_frame(&picture(40));
            tick(33);
            let _ = r.latest_frame();
        }
        let drawn = counters().0;
        assert!(drawn > 0, "the drawn phase decodes");

        // Undrawn, step 1 - the gate must **engage**, and its own counter says when: ten skipped
        // pictures prove the idle path is running. Nothing is measured yet, so a slow box only
        // makes this take longer. (A fixed sleep is what got this wrong: under load the reader and
        // the presenter were still catching up, so the "idle" second was not idle at all.)
        let mut marker = 60u8;
        let k_start = counters().2;
        let engage = Instant::now() + Duration::from_secs(20);
        while counters().2 < k_start + 10 {
            assert!(
                Instant::now() < engage,
                "the idle gate never skipped a picture: an undrawn lossless link kept decoding \
                 ({} decoded, {} received)",
                counters().0,
                counters().1
            );
            s.push_frame(&picture(marker));
            marker = marker.wrapping_add(1);
            tick(33);
        }

        // Step 2 - drain. No poll has happened since the gate engaged, so nothing new is being
        // decoded; what is left is what was already in flight (the decoder's 2-deep queue plus the
        // picture it is on, and the presenter's copies of those). Wait until every received picture
        // is accounted for as decoded or skipped: from that instant the counts cannot move except
        // by a gate failure, which is what lets step 3 assert an exact zero without depending on
        // how long a starved presenter needed.
        let drain = Instant::now() + Duration::from_secs(20);
        loop {
            let (d, rcv, k) = counters();
            if rcv <= d + k {
                break;
            }
            assert!(
                Instant::now() < drain,
                "the decode pipeline never drained: {rcv} received, {d} decoded, {k} skipped"
            );
            s.push_frame(&picture(marker));
            marker = marker.wrapping_add(1);
            tick(20);
        }

        // Step 3 - the measurement, over a window of *received pictures* (not a fixed second, so a
        // slow delivery rate stretches the sample instead of shrinking it).
        let (d0, r0, k0) = counters();
        let window = Instant::now();
        while counters().1 - r0 < 20 && window.elapsed() < Duration::from_secs(5) {
            s.push_frame(&picture(marker));
            marker = marker.wrapping_add(1);
            tick(33);
        }
        let (d1, r1, k1) = counters();
        let (decoded, received, skipped) = (d1 - d0, r1 - r0, k1 - k0);
        assert!(
            received >= 20,
            "the link delivered only {received} pictures in {:.1} s of pushing: the link, not the \
             idle gate, is what broke",
            window.elapsed().as_secs_f64()
        );
        // The property: with nothing drawing the source, nothing is decoded. The pipeline was
        // drained above and no poll has happened since, so one decode in this window is the gate
        // failing — there is nothing left in flight that could explain it.
        assert_eq!(
            decoded, 0,
            "{decoded} of {received} received pictures were decoded while nothing drew the source"
        );
        assert!(
            skipped + 1 >= received,
            "{skipped} of {received} received pictures were skipped as idle: the skip is not doing \
             the work"
        );

        // Resumed: poll again while pushing pictures the pre-pause ones cannot be confused with
        // (marker 200+). The first decoded picture must be one of *these*, byte-exact — a delta
        // against the stale pre-pause reference would fail the comparison. How long that takes is
        // not asserted: on a loaded box it says more about the scheduler than about the keyframe
        // request, which `idle_gate_tests` pins deterministically.
        let start = Instant::now();
        let mut got = None;
        let mut n = 0u32;
        while start.elapsed() < Duration::from_secs(10) {
            let m = 200 + (n % 51) as u8;
            s.push_frame(&picture(m));
            tick(33);
            n += 1;
            if let Some(f) = r.latest_frame() {
                if f.data[0] >= 200 {
                    got = Some(f);
                    break;
                }
            }
        }
        let got = got.expect("the idle link never resumed");
        assert_eq!(
            got.data,
            picture(got.data[0]).data,
            "the resumed chain is byte-exact against the source"
        );
        eprintln!(
            "C5(b): {received} received / {skipped} idle-skipped / {decoded} decoded in the idle \
             window, resumed after {n} pushed pictures"
        );
        let after = r.stats.frames_decoded.load(Ordering::Relaxed);
        assert!(after > d1, "decoding resumed");
    }

    /// Protocol 4 compatibility, verified rather than asserted: the receive loop's `_` arm is what
    /// makes an additive kind like `WANT_KEY` safe, so a record whose kind this build does not know
    /// must be ignored — and the session must keep decoding the next picture.
    #[test]
    fn an_unknown_message_kind_is_ignored_and_the_session_keeps_decoding() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let f = picture(77);
        let payload = codec::LosslessEncoder::default().encode(&f, 1, true).0;
        let hello = br#"{"proto":4,"name":"fake","width":320,"height":180,"fps":30,"codec":"Lossless","audio":false,"encrypted":false}"#
            .to_vec();
        let fake = std::thread::spawn(move || {
            fn send(s: &mut std::net::TcpStream, body: &[u8]) {
                s.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
                s.write_all(body).unwrap();
            }
            let (mut s, _) = listener.accept().unwrap();
            send(&mut s, &hello);
            // The AUTH an open link starts with.
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut auth = vec![0u8; u32::from_be_bytes(len) as usize];
            s.read_exact(&mut auth).unwrap();
            // A kind this build has never heard of...
            send(&mut s, &[200, 1, 2, 3, 4]);
            // ...then a picture the session must still decode.
            send(&mut s, &protocol::frame(kind::VIDEO, &payload));
            std::thread::sleep(Duration::from_secs(4));
        });
        let r = LinkReceiver::start(&addr, "", PathBuf::from("ffmpeg"), None);
        let mut got = None;
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end && got.is_none() {
            std::thread::sleep(Duration::from_millis(20));
            got = r.latest_frame();
        }
        let got = got.expect("a picture arriving after an unknown kind");
        assert_eq!(
            got.data, f.data,
            "the unknown record was ignored and the picture is exact"
        );
        drop(r);
        fake.join().unwrap();
    }
}

/// Which encode path a **scaled** link takes, and which decode output it hands out (L3, and the NV12
/// decode option). Both are proven by the product's own counters and frame fields, not by a bench.
#[cfg(test)]
mod scaled_link_tests {
    use super::*;
    use crate::sender::{LinkSender, SenderConfig};
    use ferrous_core::LinkCodec;
    use std::path::PathBuf;

    fn config(width: u32, height: u32) -> SenderConfig {
        SenderConfig {
            name: "scaled".into(),
            codec: LinkCodec::Jpeg {
                quality: 85,
                full_chroma: false,
            },
            width,
            height,
            fps: 30,
            port: 0,
            pin: String::new(),
            audio: false,
            ffmpeg: PathBuf::from("ffmpeg"),
            external_stream: false,
        }
    }

    fn canvas(w: u32, h: u32, v: u8) -> VideoFrame {
        let mut d = vec![0u8; (w * h * 4) as usize];
        for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[v, (i % 251) as u8, (i / w as usize) as u8, 255]);
        }
        VideoFrame::new(w, h, d)
    }

    fn wait_until(mut f: impl FnMut() -> bool, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }

    /// L3's claim, on the sender's classification: a 640x360 canvas sent over a 320x180 link takes
    /// `codec::scale` + the colour conversion (`frames_from_bgra`), while the same canvas carrying the
    /// GPU's 320x180 JFIF planes is encoded straight from them (`frames_from_gpu_yuv`). The engine
    /// takes the second path only when its NV12 plan is `Scaled` (see `plan_nv12_served`); every case
    /// where the plan is `Canvas`/`Off` — a canvas-size output, two link sizes, mixed chroma, no GPU
    /// pass — lands on the first, which is where the CPU box filter runs.
    #[test]
    fn a_scaled_link_encodes_the_gpu_planes_and_scales_a_bgra_canvas() {
        let s = LinkSender::start(config(320, 180)).expect("sender");
        let _r = LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(
            wait_until(
                || s.stats.clients.load(Ordering::Relaxed) > 0,
                Duration::from_secs(10)
            ),
            "no receiver ever connected"
        );

        // (a) A CPU canvas: the pre-L3 fallback.
        s.push_frame(&canvas(640, 360, 10));
        assert!(
            wait_until(
                || s.stats.frames_from_bgra.load(Ordering::Relaxed) >= 1,
                Duration::from_secs(5)
            ),
            "the BGRA canvas was not encoded through the CPU path"
        );

        // (b) The same canvas with the GPU's planes at the *link* size attached: what the engine's
        // `Nv12Plan::Scaled` hands over. No scale, no colour conversion.
        let mut gpu = canvas(640, 360, 20);
        gpu.nv12 = Some(std::sync::Arc::new(vec![120u8; 320 * 180 * 3 / 2]));
        gpu.nv12_jfif = true;
        s.push_frame(&gpu);
        assert!(
            wait_until(
                || s.stats.frames_from_gpu_yuv.load(Ordering::Relaxed) >= 1,
                Duration::from_secs(5)
            ),
            "the GPU planes at the link size were not taken"
        );

        assert_eq!(
            s.stats.frames_from_bgra.load(Ordering::Relaxed),
            1,
            "exactly the canvas without planes was scaled on the CPU"
        );
        assert_eq!(
            s.stats.frames_from_gpu_yuv.load(Ordering::Relaxed),
            1,
            "exactly the frame carrying the planes skipped the scale"
        );
    }

    /// The NV12 decode option, through the real session: BGRA by default, planes when asked for, and
    /// a JFIF picture is never handed to a BGRA consumer (the BT.709 conversion would be wrong).
    #[test]
    fn the_nv12_decode_option_hands_out_planes_and_never_shows_them_as_bgra() {
        let s = LinkSender::start(config(320, 180)).expect("sender");
        let r = LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        let mut i = 0u8;
        let mut next = |s: &LinkSender| {
            s.push_frame(&canvas(320, 180, i));
            i = i.wrapping_add(1);
        };

        // Default: BGRA, and the NV12 poll has nothing to hand over.
        assert!(!r.nv12_decode());
        assert!(
            wait_until(
                || {
                    next(&s);
                    std::thread::sleep(Duration::from_millis(20));
                    r.latest_frame().is_some()
                },
                Duration::from_secs(10)
            ),
            "no BGRA picture by default"
        );
        assert!(
            r.latest_nv12_frame().is_none(),
            "a BGRA picture is not an NV12 frame"
        );

        // Asked for: the next pictures arrive as planes.
        r.set_nv12_decode(true);
        assert!(r.nv12_decode());
        let mut planes = None;
        assert!(
            wait_until(
                || {
                    next(&s);
                    std::thread::sleep(Duration::from_millis(20));
                    planes = r.latest_nv12_frame();
                    planes.is_some()
                },
                Duration::from_secs(10)
            ),
            "no NV12 picture after asking for one"
        );
        let planes = planes.expect("planes");
        assert!(planes.data.is_empty(), "an NV12 frame carries no BGRA");
        assert_eq!(
            planes.src_nv12.as_ref().map(|p| p.len()),
            Some(320 * 180 * 3 / 2)
        );
        assert!(
            planes.nv12_jfif,
            "JPEG's YCbCr, which a consumer must convert with the JFIF matrix"
        );
        // The safety net: a pixels consumer gets nothing rather than BT.709-coloured JPEG.
        assert!(
            r.latest_frame().is_none(),
            "a JFIF NV12 picture must not be shown as BGRA"
        );

        // Back to the default, without a reconnect: BGRA again.
        r.set_nv12_decode(false);
        assert!(
            wait_until(
                || {
                    next(&s);
                    std::thread::sleep(Duration::from_millis(20));
                    r.latest_frame().is_some()
                },
                Duration::from_secs(10)
            ),
            "no BGRA picture after turning the option off"
        );
        assert!(r.stats.connected.load(Ordering::Relaxed), "still connected");
    }
}

#[cfg(test)]
mod idle_release_tests {
    use super::*;

    /// C5(b): the BGRA cache is a copy, so clearing it never invalidates a consumer's picture; the
    /// counter is the bytes the cache was holding.
    #[test]
    fn clearing_the_bgra_cache_keeps_a_consumers_copy_and_counts_the_bytes() {
        let stats = ReceiverStats::default();
        let f = VideoFrame::new(4, 4, vec![9u8; 4 * 4 * 4]);
        let held = f.clone();
        let cache = Mutex::new(Some((1usize, f)));
        release_bgra_cache(&cache, &stats);
        assert!(cache.lock().is_none(), "the cache is empty");
        assert_eq!(
            stats.bgra_cache_bytes_released.load(Ordering::Relaxed),
            4 * 4 * 4
        );
        assert_eq!(
            held.data.len(),
            4 * 4 * 4,
            "the consumer's picture survives"
        );
    }

    /// C5(b): the record bodies in the free channel belong to no read or decode, so the idle drain
    /// can drop them; a second drain is empty.
    #[test]
    fn idle_drains_the_free_record_bodies() {
        let mut reader = FrameReader::with_pool(BodyPool::new());
        reader.recycle(vec![0u8; 100]);
        reader.recycle(vec![0u8; 200]);
        let (bodies, bytes) = reader.release_idle_bodies();
        assert_eq!(bodies, 2);
        assert_eq!(bytes, 300);
        assert_eq!(reader.release_idle_bodies(), (0, 0));
    }
}
