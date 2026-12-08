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
///   [`STALL_AFTER`]; `connected` is false in this state. If data resumes inside [`SESSION_SILENCE`]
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
    /// [`AUDIO_UNDERRUN_AFTER_US`], with `audio_silence_ms` their total length. The current queue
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
    /// [`AUDIO_DRIFT_WINDOW_US`], ppm (positive = the queue is growing). Only meaningful after the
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

    /// A session is up and the transport delivered something within [`STALL_AFTER`]. False while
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

    /// Nothing has arrived for [`STALL_AFTER`] but the session still exists: report it immediately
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
            "state {} | frames recv {} dec {} disp {} drop {} late {} idle {} stale {} | recv->decode p50 {:.2} ms / p95 {:.2} ms | recv->display p50 {:.2} ms / p95 {:.2} ms | handoff p50 {:.2} ms / p95 {:.2} ms / max {:.2} ms ({} samples) | ring cap {} (p95 {} ms) | audio recv {} played {} late {} dropped {} cut {} underruns {} silence {} ms | audio buffer {} ms (hold {} ms of jitter {} ms) | decode backlog {} | orderer stalls {} ({} ms) | {}",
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
    /// How many decoded pictures may wait before the oldest is dropped (AUDIT-LINK-FULL L8/§14.12).
    /// Starts at the ceiling and adapts from the measured hand-off p95 between [`TIMELINE_FLOOR`]
    /// and [`TIMELINE_CEILING`]; published as `timeline_cap` with the p95 that produced it.
    cap: usize,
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
            last_adapt: Instant::now(),
        }
    }

    /// Microseconds on the local presentation clock.
    pub(crate) fn now_us(&self) -> u64 {
        self.clock.now_us()
    }

    /// Re-derives the picture cap from the measured hand-off p95, at most once per
    /// [`TIMELINE_ADAPT`] (AUDIT-LINK-FULL §14.12).
    ///
    /// The p95 is the age of a picture when the consumer took it, and it contains the pacer's jitter
    /// delay — the very thing that makes decoded pictures wait — so the cap grows with the delay the
    /// link is actually using. Until a sample exists the cap stays at the ceiling; the step is
    /// `raise at once, lower one frame per tick` (see [`timeline_cap_step`]).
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
        self.cap = timeline_cap_step(self.cap, target);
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
        // the adaptive one (§14.12) — never above `TIMELINE_CEILING`, never below the floor.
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
        if fallback.is_some() {
            self.current = fallback;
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
        self.current = None;
        self.handed_seq = None;
        // Ends the session for any decoder that still holds a `PlayOut` (see the field comment).
        self.session = self.session.wrapping_add(1);
        self.publish_retained();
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

/// Whether a failed attempt is worth the fast retry step (C10).
///
/// Transient: the peer is absent, restarting or silent — refused/reset/aborted/EOF/broken pipe, a
/// read timeout, our own silence deadline, or the decode orderer giving up. Everything else is a
/// configuration, protocol or authentication failure (`"Gaming PC" needs a PIN`, a different build, a
/// picture size this PC cannot use): it will not fix itself in 250 ms, so those retries go straight
/// to the slow step and the useful message stays on screen.
fn is_transient_failure(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    if e.downcast_ref::<TransportLost>().is_some() || e.downcast_ref::<DecodeStalled>().is_some() {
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

/// The attempt number that maps to the 2 s cap in [`retry_delay`]; a permanent failure starts there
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

/// A deterministic pseudo-random ±20 % for [`retry_delay`], from the clock and the attempt number.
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
                // Reconnect loop (C10). `last_ended`/`ever_connected` turn a bare retry into
                // observability; `first_failure` drives the fast-then-backoff schedule.
                let mut last_ended: Option<Instant> = None;
                let mut ever_connected = false;
                let mut first_failure: Option<Instant> = None;
                let mut failed_attempts: u32 = 0;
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
                                attempt_start,
                                reconnect_from,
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
/// [`AUDIO_UNDERRUN_AFTER_US`], and remembers when the silence began so its length is added when the
/// next call plays.
///
/// **The underrun policy is deliberate: silence, counted.** Nothing is repeated and nothing is
/// stretched: a repeated sample is a DC step (a click) and a hold is a tone, while the mixer's own
/// 60 ms queue covers anything shorter than [`AUDIO_UNDERRUN_AFTER_US`]. The next chunk is scheduled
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
                // L17: the FFmpeg-fed hardware decode is decode work too.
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

/// How long the presenter waits for a missing sequence number before it concludes the decode that
/// should have produced it is never coming (L16). A 1080p JPEG decode p99 is ~14 ms and the deepest
/// queue in front of the workers is a few pictures, so 1 s is unambiguous: it means a worker died
/// (panic, allocation failure on a large keyframe) or a decoder wedged.
const ORDERER_STALL: Duration = Duration::from_secs(1);
/// How often the presenter wakes while no decode completes, so a stall is noticed without traffic.
const ORDERER_TICK: Duration = Duration::from_millis(100);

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
/// the Link's own decode/presenter threads move — the engine's render and compose threads and the
/// user's game keep their own priority. The trade is the one the sender already made for its encode
/// workers: *a late picture is a dropped frame on the display; a starved game is a stutter the user
/// feels*. On the 3900X the receiver is also the encoder host, so its normal-priority decode workers
/// compete with both.
///
/// The **default keeps today's behaviour (normal)** because the trade has not been measured on the
/// real pair, and it cannot be: in a loopback run the decoder and the encoder share one box, so
/// lowering the decode threads starves the encoder too and the hand-off p95 moves for the wrong
/// reason. `FERROUS_LINK_DECODE_PRIORITY=below` opts in; the pair run (with a game or an encoder
/// saturating the CPU) decides whether that becomes the default.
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

/// The policy from the environment value (`None` when unset): `below` or `1` asks for below-normal,
/// anything else is normal. Split out so it is testable without touching the process environment.
fn priority_from(value: Option<&str>) -> WorkerPriority {
    match value.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("below") || v == "1" => WorkerPriority::BelowNormal,
        _ => WorkerPriority::Normal,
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

/// Reads length-prefixed records while keeping partial framing across deadline wake-ups.
///
/// The session has to wake up *before* it gives up, so it can publish [`LinkSession::Stalled`] at
/// [`STALL_AFTER`] instead of waiting out the 3 s session deadline (C10). The generic
/// `protocol::read_raw_interruptible` cannot report "the deadline passed" without losing the bytes of
/// a half-read record, so this keeps them: a timeout returns `Ok(None)` and the next call resumes
/// exactly where the last one stopped.
struct FrameReader {
    len: [u8; 4],
    len_filled: usize,
    body: Vec<u8>,
    body_filled: usize,
    have_len: bool,
}

impl FrameReader {
    fn new() -> Self {
        Self {
            len: [0; 4],
            len_filled: 0,
            body: Vec::new(),
            body_filled: 0,
            have_len: false,
        }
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
                        self.body.clear();
                        self.body.resize(len, 0);
                        self.body_filled = 0;
                        self.have_len = true;
                        if len == 0 {
                            // A zero-length record is legal framing and must not read the body
                            // (a zero-length read looks like EOF).
                            self.have_len = false;
                            self.len_filled = 0;
                            return Ok(Some(Vec::new()));
                        }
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
        let stats = stats.clone();
        thread::spawn(move || {
            while alive.load(Ordering::Relaxed) {
                let Ok(sealed) = tx.lock().seal(protocol::frame(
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
                        // L17: decode work yields to the game and the encoder on this PC (opt-in).
                        apply_decode_priority();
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
    // Set by the presenter when a lossless orderer stalls: skipping a delta would corrupt the chain,
    // so the session ends and reconnects (the sender forces a keyframe for a joining client, which is
    // the recovery path — no wire message needed).
    let decode_stalled = Arc::new(AtomicBool::new(false));
    let presenter = {
        let (timeline, stats, offset, fps, pace) = (
            timeline.clone(),
            stats.clone(),
            offset.clone(),
            hello.fps,
            pace.clone(),
        );
        let codec = hello.codec;
        let stalled_flag = decode_stalled.clone();
        thread::Builder::new()
            .name("link-present".into())
            .spawn(move || {
                // L17: the orderer/presenter is decode-side work; same policy as the workers.
                apply_decode_priority();
                let mut pacer = Pacer::new(fps, pace);
                let mut orderer = Orderer::new();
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
                            log::warn!(
                                "Ferrous Link: the decode orderer waited {} ms for a missing picture \
                                 (stall {}); skipped {skipped} sequence number(s). {}",
                                waited.as_millis(),
                                count,
                                if codec == CodecKind::Lossless {
                                    "Lossless deltas need a keyframe: reconnecting"
                                } else {
                                    "JPEG pictures are independent: continuing with the newest"
                                }
                            );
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
    let mut framed = FrameReader::new();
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
                //
                // C10: the **first** picture of a session is never idle-skipped. A source that is
                // re-drawn exactly when its link reconnects would otherwise lose the one picture the
                // new session brings (a static sender then only repeats), and the UI would sit in
                // `Recovering` with nothing to show. One decode per session is bounded and cheap.
                if hello.codec == CodecKind::Jpeg
                    && !stats.awaiting_picture()
                    && timeline.lock().trim_idle()
                {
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
                        // can't decode this fast; skip rather than lag. That is a backlog drop,
                        // not a decode failure (L7) — the decoder never saw the picture.
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            stats.decode_backlog_drops.fetch_add(1, Ordering::Relaxed);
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

    /// L17: the policy is opt-in, so the default keeps today's behaviour until the pair measures it.
    #[test]
    fn the_decode_priority_policy_is_opt_in() {
        assert_eq!(priority_from(None), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("normal")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("0")), WorkerPriority::Normal);
        assert_eq!(priority_from(Some("below")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some(" BELOW ")), WorkerPriority::BelowNormal);
        assert_eq!(priority_from(Some("1")), WorkerPriority::BelowNormal);
    }

    /// L17 mechanism: `SetThreadPriority` on the worker thread, not the process. Read back with
    /// `GetThreadPriority` so the test proves the OS saw it.
    #[cfg(windows)]
    #[test]
    fn the_decode_priority_moves_the_worker_thread_not_the_process() {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentThread, GetPriorityClass, GetThreadPriority,
            THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
        };
        let class_before = unsafe { GetPriorityClass(GetCurrentProcess()) };
        let read = |policy: WorkerPriority| {
            force_decode_priority(policy);
            std::thread::spawn(|| {
                apply_decode_priority();
                // SAFETY: reads this thread's own priority.
                unsafe { GetThreadPriority(GetCurrentThread()) }
            })
            .join()
            .expect("the probe thread")
        };
        let previous = force_decode_priority(WorkerPriority::Normal);
        assert_eq!(
            read(WorkerPriority::Normal),
            THREAD_PRIORITY_NORMAL.0,
            "the default leaves the worker at normal priority"
        );
        assert_eq!(
            read(WorkerPriority::BelowNormal),
            THREAD_PRIORITY_BELOW_NORMAL.0,
            "the opt-in lowers the worker thread"
        );
        force_decode_priority(previous);
        assert_eq!(
            unsafe { GetPriorityClass(GetCurrentProcess()) },
            class_before,
            "the process priority class is untouched: threads only"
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
