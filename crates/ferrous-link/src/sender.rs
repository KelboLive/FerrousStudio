//! Sending side: accepts receivers, encodes frames once, fans them out.

use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, TrySendError};
use ferrous_core::{EncoderSettings, LinkCodec, RateControl, VideoFrame};
use parking_lot::Mutex;

use crate::codec::{self, LosslessEncoder};
use crate::discovery::{self, Announcement};
use crate::protocol::{self, kind, Cipher, CodecKind, Hello};

#[derive(Clone, Debug)]
pub struct SenderConfig {
    pub name: String,
    pub codec: LinkCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub port: u16,
    pub pin: String,
    pub audio: bool,
    pub ffmpeg: PathBuf,
    /// Hardware codec only: the compressed stream (MPEG-TS) comes from Ferrous's in-process GPU
    /// encoder through [`LinkSender::stream_input`] instead of an FFmpeg process fed with frames.
    pub external_stream: bool,
}

// ---------------------------------------------------------------------------------------------
// Settings hot-apply (AUDIT-LINK-FULL L14)
// ---------------------------------------------------------------------------------------------

/// One Link setting, as named by an [`ApplyReport`]: either applied to the running sender or a
/// reason a restart is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyField {
    /// Audio on/off: `push_audio` stops/starts feeding the wire; a receiver plays whatever arrives.
    Audio,
    /// JPEG quality: read per picture, and the quantisation tables travel inside each JPEG, so a
    /// receiver decodes the new quality without any wire field (no `PROTO_VERSION` change).
    Quality,
    /// The name receivers show — carried in the Hello and the discovery beacon.
    Name,
    /// The advertised frame rate — carried in the Hello.
    Fps,
    /// Wire picture size — carried in the Hello and baked into the encoders.
    Size,
    /// The listener's port.
    Port,
    /// The pairing PIN — per-connection key material.
    Pin,
    /// Codec kind, chroma layout, or a hardware encoder's bitrate/preset.
    Codec,
    /// Which encoder source feeds the sender (in-process GPU encoder vs FFmpeg).
    EncoderSource,
}

impl ApplyField {
    /// The field's name in the log line a settings apply writes.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Quality => "JPEG quality",
            Self::Name => "name",
            Self::Fps => "frame rate",
            Self::Size => "picture size",
            Self::Port => "port",
            Self::Pin => "PIN",
            Self::Codec => "codec",
            Self::EncoderSource => "encoder source",
        }
    }
}

/// What a [`LinkSender::apply`] would do with a new [`SenderConfig`].
///
/// `hot` is applied in place, so every receiver stays connected. `rebuild` names each field that is
/// a **session fact** and cannot change under live connections, with the reason; the caller restarts
/// the sender for those (and the restart is what makes the change take effect).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Fields applied to the running sender.
    pub hot: Vec<ApplyField>,
    /// Fields that need a restart, with why.
    pub rebuild: Vec<(ApplyField, &'static str)>,
}

impl ApplyReport {
    /// Whether the caller must replace the sender instead of keeping it.
    pub fn needs_rebuild(&self) -> bool {
        !self.rebuild.is_empty()
    }

    /// Nothing changed.
    pub fn is_noop(&self) -> bool {
        self.hot.is_empty() && self.rebuild.is_empty()
    }

    /// The one-line summary a soak/UI can show: `hot: JPEG quality; restart: codec (…)`.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.hot.is_empty() {
            parts.push(format!(
                "hot: {}",
                self.hot
                    .iter()
                    .map(|f| f.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !self.rebuild.is_empty() {
            parts.push(format!(
                "restart: {}",
                self.rebuild
                    .iter()
                    .map(|(f, why)| format!("{} ({why})", f.label()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        parts.join("; ")
    }

    /// Says what happened, once, at the level the outcome deserves: a hot apply is information (the
    /// picture stays up), a restart is a warning because every receiver reconnects.
    pub fn log(&self, name: &str) {
        if self.is_noop() {
            return;
        }
        if !self.hot.is_empty() {
            log::info!(
                "Ferrous Link \"{name}\": applied {} to the running sender; receivers stay connected",
                self.hot
                    .iter()
                    .map(|f| f.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        for (field, why) in &self.rebuild {
            log::warn!(
                "Ferrous Link \"{name}\": {} cannot be applied live ({why}); the sender must be \
                 restarted, which reconnects every receiver",
                field.label()
            );
        }
    }
}

/// The diff behind [`LinkSender::apply`]: which fields can change under live receivers and which are
/// session facts. Split out so the table is testable without a socket.
pub fn diff_config(old: &SenderConfig, new: &SenderConfig) -> ApplyReport {
    let mut r = ApplyReport::default();
    // Audio is just a gate on the sender's own feed and its ordered-queue budget.
    if old.audio != new.audio {
        r.hot.push(ApplyField::Audio);
    }
    match (&old.codec, &new.codec) {
        (
            LinkCodec::Jpeg {
                quality: q0,
                full_chroma: c0,
            },
            LinkCodec::Jpeg {
                quality: q1,
                full_chroma: c1,
            },
        ) => {
            if c0 != c1 {
                r.rebuild.push((
                    ApplyField::Codec,
                    "4:4:4 chroma changes the JPEG encoder and the GPU pass",
                ));
            } else if q0 != q1 {
                r.hot.push(ApplyField::Quality);
            }
        }
        (a, b) if a == b => {}
        _ => r.rebuild.push((
            ApplyField::Codec,
            "the codec is built at start; switching it is a new session",
        )),
    }
    if old.width != new.width || old.height != new.height {
        r.rebuild.push((
            ApplyField::Size,
            "the wire size is in the Hello and baked into the encoders",
        ));
    }
    if old.fps != new.fps {
        r.rebuild.push((
            ApplyField::Fps,
            "the frame rate is in the Hello; the receiver's frame period and pacer are built from \
             it, and there is no wire field to change it live",
        ));
    }
    if old.port != new.port {
        r.rebuild.push((
            ApplyField::Port,
            "the listener's port cannot change under live connections",
        ));
    }
    if old.pin != new.pin {
        r.rebuild.push((
            ApplyField::Pin,
            "the PIN is per-connection key material; a new one must re-pair every receiver",
        ));
    }
    if old.name != new.name {
        r.rebuild.push((
            ApplyField::Name,
            "the name is in the Hello and the discovery beacon, both sent at start",
        ));
    }
    if old.external_stream != new.external_stream {
        r.rebuild.push((
            ApplyField::EncoderSource,
            "it selects which encoder feeds the sender",
        ));
    }
    if matches!(old.codec, LinkCodec::Hardware { .. }) && old.ffmpeg != new.ffmpeg {
        r.rebuild.push((
            ApplyField::EncoderSource,
            "the encoder command is built at start",
        ));
    }
    r
}

// ---------------------------------------------------------------------------------------------
// Bandwidth estimate and adaptive quality (AUDIT-LINK-FULL L11)
// ---------------------------------------------------------------------------------------------

/// The absolute floor of the adaptive quality band: even when the socket is saturated, the picture
/// does not fall below this.
pub const QUALITY_FLOOR: u8 = 55;
/// How far below the user's setting the controller may go. The band is
/// `[adaptive_quality_floor(target), target]`, so q92 can reach 67 and q85 can reach 60.
const QUALITY_SPAN: u8 = 25;
/// One congestion step down, in quality points: 92 → 85 is the first step the audit names.
const QUALITY_DOWN_STEP: u8 = 7;
/// One recovery step up. Slower than the step down, so a marginal link settles low instead of hunting.
const QUALITY_UP_STEP: u8 = 3;
/// Consecutive 1 Hz congested samples before a step down: a one-second hiccup is absorbed.
const CONGESTED_TICKS: u32 = 2;
/// Consecutive clean seconds required after a back-off before quality climbs at all.
const CLEAN_HOLD_TICKS: u32 = 10;
/// A single record write longer than this is the socket pushing back (soft signal).
const BLOCK_SOFT_MS: u64 = 25;
/// A write this long means the path cannot take a frame's worth of bytes in a frame period.
const BLOCK_HARD_MS: u64 = 100;

/// The lowest quality the adaptive controller may use when the user asked for `target`.
///
/// Never above the target (a user who chose q40 has nothing to give back) and never below
/// [`QUALITY_FLOOR`].
pub fn adaptive_quality_floor(target: u8) -> u8 {
    target
        .saturating_sub(QUALITY_SPAN)
        .max(QUALITY_FLOOR)
        .min(target)
}

/// Whether the adaptive controller runs: on for a JPEG link unless `FERROUS_LINK_ADAPT=0` (an
/// operator escape hatch, and the switch a measurement can compare against). The estimate and the
/// stats are recorded either way, so a disabled controller still publishes its bandwidth estimate.
fn adapt_enabled() -> bool {
    std::env::var_os("FERROUS_LINK_ADAPT").is_none_or(|v| v != "0" && !v.is_empty())
}

/// What one 1 Hz sample of the socket's own accounting says.
///
/// Filled from the sender's existing gauges: `delivered` is the delta of bytes the client writers
/// actually accepted (`SenderStats::wire_bytes`, staged or written), `offered` the delta of bytes the
/// broadcaster queued (`SenderStats::bytes_sent`), both per connected client; the queue terms are the
/// depths [`sample_queues`] already reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct SocketSample {
    /// Bytes the client writers put on the wire this window, per client.
    pub delivered_bps: f64,
    /// Bytes the broadcaster offered this window, per client.
    pub offered_bps: f64,
    /// Longest a single record write blocked in this window, milliseconds.
    pub blocked_ms: u64,
    /// The **ordered queue** as a fraction of the codec's [`queue_budget`]. Staged record bytes
    /// (`SenderStats::staged_bytes`) are deliberately not folded in — see
    /// [`SenderStats::ordered_queue_frac`].
    pub queue_frac: f64,
    /// Every connected client's video deque is at [`VIDEO_QUEUE`] (the newest-wins path is shedding).
    pub video_saturated: bool,
}

/// The controller's verdict for one sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Congestion {
    /// The path is carrying what is offered with room to spare.
    Clean,
    /// Between the two thresholds: no evidence either way, so nothing moves (the dead band that
    /// stops a link oscillating around a threshold).
    Neutral,
    /// The socket is pushing back.
    Congested,
}

/// The sender's bandwidth estimate: a 1 Hz EWMA of what the socket accepted (and of what was
/// offered), plus the classification the quality controller reads.
///
/// AUDIT-LINK-FULL L11: nothing used to read the rate the sender already measured. This is local-only
/// by design — it sees the sender's own congestion (writes blocking, the queue growing), not the
/// receiver's decode — so it needs no wire message and no `PROTO_VERSION` change.
pub struct SocketEstimate {
    delivered: f64,
    offered: f64,
}

impl Default for SocketEstimate {
    fn default() -> Self {
        Self::new()
    }
}

impl SocketEstimate {
    /// EWMA weight for a 1 Hz sample: ~3 s of memory. Long enough that one slow second does not move
    /// the estimate, short enough that a sustained stall is visible in a few seconds.
    pub const SMOOTHING: f64 = 0.3;

    pub fn new() -> Self {
        Self {
            delivered: 0.0,
            offered: 0.0,
        }
    }

    /// Folds one window in. Call once per second, before [`SocketEstimate::classify`].
    pub fn record(&mut self, s: &SocketSample) {
        let a = Self::SMOOTHING;
        self.delivered += a * (s.delivered_bps - self.delivered);
        self.offered += a * (s.offered_bps - self.offered);
    }

    /// Smoothed bytes per second the socket accepted, per client.
    pub fn delivered_bps(&self) -> f64 {
        self.delivered
    }

    /// Smoothed bytes per second the broadcaster offered, per client.
    pub fn offered_bps(&self) -> f64 {
        self.offered
    }

    /// Classifies one sample with hysteresis: `Congested` needs a hard signal (a long write block, a
    /// queue past half its budget, a saturated video deque *while* writes are slow, or the socket
    /// falling well behind what is offered — including accepting nothing at all); `Clean` needs every
    /// signal quiet. Anything between is `Neutral`, which the controller treats as "do nothing" — that
    /// dead band is what keeps a marginal link from flapping between two qualities.
    pub fn classify(&self, s: &SocketSample) -> Congestion {
        // Nothing is being offered (no clients, or a static scene with no new pictures): no evidence
        // either way. In particular an idle link must not climb, and must not be declared clean.
        if self.offered <= 0.0 {
            return Congestion::Neutral;
        }
        // Per second: a real gap, not the one-frame jitter between enqueue and write. `delivered` of
        // zero (a write stuck in the kernel) is the largest gap there is.
        let behind = self.offered > self.delivered * 1.5 + 256.0 * 1024.0;
        // The hard form of the video signal is a saturated deque *while writes are slow*: a deque at
        // its cap alone can be a short burst, but if the socket is also taking >25 ms to write, the
        // pictures are being shed and the path cannot carry the offered quality.
        let saturated_slow = s.video_saturated && s.blocked_ms >= BLOCK_SOFT_MS;
        let hard =
            s.blocked_ms >= BLOCK_HARD_MS || s.queue_frac >= 0.50 || saturated_slow || behind;
        let soft =
            s.blocked_ms >= BLOCK_SOFT_MS || s.queue_frac > 0.15 || s.video_saturated || behind;
        if hard {
            Congestion::Congested
        } else if soft {
            Congestion::Neutral
        } else {
            Congestion::Clean
        }
    }
}

/// The adaptive quality band: the user's setting is the ceiling, [`adaptive_quality_floor`] the floor,
/// and the controller walks inside it with hysteresis.
///
/// Steps down after [`CONGESTED_TICKS`] consecutive congested seconds, by [`QUALITY_DOWN_STEP`]; a
/// `Neutral` sample resets both streaks, so an alternating signal never moves quality at all. It only
/// climbs after [`CLEAN_HOLD_TICKS`] consecutive clean seconds, then by [`QUALITY_UP_STEP`] a second.
/// `Neutral` samples between steps keep it planted, which is what makes a link that sits on a
/// threshold settle rather than oscillate.
pub struct QualityState {
    adaptive: bool,
    target: AtomicU8,
    effective: AtomicU8,
    floor: AtomicU8,
    down_streak: AtomicU32,
    clean_streak: AtomicU32,
    down_steps: AtomicU64,
    up_steps: AtomicU64,
}

impl QualityState {
    /// `adaptive = false` pins `effective` to `target` (the controller is off), which is what
    /// `FERROUS_LINK_ADAPT=0` and the non-JPEG codecs use.
    pub fn new(target: u8, adaptive: bool) -> Self {
        Self {
            adaptive,
            target: AtomicU8::new(target),
            effective: AtomicU8::new(target),
            floor: AtomicU8::new(adaptive_quality_floor(target)),
            down_streak: AtomicU32::new(0),
            clean_streak: AtomicU32::new(0),
            down_steps: AtomicU64::new(0),
            up_steps: AtomicU64::new(0),
        }
    }

    /// The quality the user set (the band's ceiling).
    pub fn target(&self) -> u8 {
        self.target.load(Ordering::Relaxed)
    }

    /// The quality the encoder should use right now.
    pub fn effective(&self) -> u8 {
        self.effective.load(Ordering::Relaxed)
    }

    /// The lowest quality the controller may use at the current target.
    pub fn floor(&self) -> u8 {
        self.floor.load(Ordering::Relaxed)
    }

    pub fn down_steps(&self) -> u64 {
        self.down_steps.load(Ordering::Relaxed)
    }

    pub fn up_steps(&self) -> u64 {
        self.up_steps.load(Ordering::Relaxed)
    }

    /// The user changed the slider: the new setting wins immediately (a restart of the back-off,
    /// not a gradual transition), and the band is rebuilt around it.
    pub fn set_target(&self, target: u8) {
        self.target.store(target, Ordering::Relaxed);
        self.floor
            .store(adaptive_quality_floor(target), Ordering::Relaxed);
        self.effective.store(target, Ordering::Relaxed);
        self.down_streak.store(0, Ordering::Relaxed);
        self.clean_streak.store(0, Ordering::Relaxed);
    }

    /// One 1 Hz controller tick; returns the effective quality afterwards.
    pub fn tick(&self, c: Congestion) -> u8 {
        let target = self.target.load(Ordering::Relaxed);
        let floor = self.floor.load(Ordering::Relaxed);
        if !self.adaptive || target <= floor {
            self.effective.store(target, Ordering::Relaxed);
            return target;
        }
        match c {
            Congestion::Congested => {
                self.clean_streak.store(0, Ordering::Relaxed);
                let n = self.down_streak.load(Ordering::Relaxed).saturating_add(1);
                self.down_streak.store(n, Ordering::Relaxed);
                if n >= CONGESTED_TICKS {
                    self.down_streak.store(0, Ordering::Relaxed);
                    let cur = self.effective.load(Ordering::Relaxed);
                    let next = cur.saturating_sub(QUALITY_DOWN_STEP).max(floor);
                    if next < cur {
                        self.effective.store(next, Ordering::Relaxed);
                        self.down_steps.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Congestion::Clean => {
                self.down_streak.store(0, Ordering::Relaxed);
                let n = self.clean_streak.load(Ordering::Relaxed).saturating_add(1);
                let cur = self.effective.load(Ordering::Relaxed);
                if cur < target && n > CLEAN_HOLD_TICKS {
                    let next = (cur + QUALITY_UP_STEP).min(target);
                    self.effective.store(next, Ordering::Relaxed);
                    self.up_steps.fetch_add(1, Ordering::Relaxed);
                    // One step per clean second after the hold, not a burst.
                    self.clean_streak.store(CLEAN_HOLD_TICKS, Ordering::Relaxed);
                } else {
                    self.clean_streak.store(n, Ordering::Relaxed);
                }
            }
            Congestion::Neutral => {
                // The dead band: no evidence, so nothing moves and no streak survives it.
                self.down_streak.store(0, Ordering::Relaxed);
                self.clean_streak.store(0, Ordering::Relaxed);
            }
        }
        self.effective.load(Ordering::Relaxed)
    }
}

/// How a JPEG worker can encode one frame.
enum JpegSource<'a> {
    /// The GPU's YCbCr, exactly at the Link's size and chroma layout: compress it directly.
    GpuYuv(&'a [u8]),
    /// A CPU picture: the worker scales and converts it (the pre-L3 fallback).
    Bgra,
    /// Neither: no pixels at all, so the sequence is answered empty and skipped.
    Empty,
}

/// Classify a frame for a JPEG worker. The GPU planes' *length* is the proof of their size:
/// `3/2` bytes a pixel for 4:2:0, `3` for 4:4:4. The frame's own `width`/`height` are the canvas,
/// which may be larger than a scaled Link; requiring equality (the pre-L3 rule) is why a scaled
/// Link fell back to BGRA. A plane set at another size (a recording's encoder size), video-range
/// planes, or no planes at all fall back to the CPU picture.
fn jpeg_source(f: &VideoFrame, w: u32, h: u32, full_chroma: bool) -> JpegSource<'_> {
    let pixels = (w as usize).checked_mul(h as usize);
    if f.nv12_jfif {
        if let (Some(n), Some(pixels)) = (f.nv12.as_deref(), pixels) {
            let want = if full_chroma {
                pixels * 3
            } else {
                pixels * 3 / 2
            };
            if n.len() == want {
                return JpegSource::GpuYuv(n.as_slice());
            }
        }
    }
    if f.data.is_empty() {
        JpegSource::Empty
    } else {
        JpegSource::Bgra
    }
}

/// The codec facts a UI needs to name what this sender puts on the wire. Published once at
/// [`LinkSender::start`] and read back through [`SenderStats::codec`]; the counters that change per
/// message stay as atomics on [`SenderStats`] itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SenderCodec {
    /// JPEG, lossless (LZ4 delta/key), or a hardware (in-process/FFmpeg) MPEG-TS stream.
    pub kind: CodecKind,
    /// JPEG only: 4:4:4 chroma instead of 4:2:0. Always false for the other kinds.
    pub full_chroma: bool,
    /// Width of the picture sent on the wire, in pixels.
    pub width: u32,
    /// Height of the picture sent on the wire, in pixels.
    pub height: u32,
    /// Frame rate the sender advertises in its handshake, frames per second.
    pub fps: u32,
}

/// Live numbers for the UI and the stats dock.
#[derive(Default)]
pub struct SenderStats {
    pub clients: AtomicU32,
    /// TCP connections the accept loop has taken since start. Counted at `accept`, before the
    /// handshake, so it is the join-attempt number: `clients` is how many of them completed. C14 uses
    /// it to time the accept wake-up without a receiver handshake in the measurement.
    pub connections: AtomicU64,
    /// Times the accept loop's `accept()` returned `WouldBlock`: the **polling** path. A blocking
    /// listener sleeps in the kernel and never returns it, so this stays 0 for the life of the
    /// sender. A non-zero count means the accept path went back to polling (the pre-C14 30 ms loop
    /// incremented it while idle). Diagnostic: C14's mechanism is asserted on this, not on a
    /// stopwatch. Not shown by the dock or the FFI.
    pub accept_polls: AtomicU64,
    pub frames_sent: AtomicU64,
    /// Frames a receiver couldn't take in time (per receiver, summed).
    pub frames_dropped: AtomicU64,
    /// Frames skipped because the encoder was still busy.
    ///
    /// The **sum** of [`SenderStats::frames_skipped_in_flight`] and
    /// [`SenderStats::frames_encode_shed`]. It is kept as one number so the soak's
    /// `frames_skipped > 0` gate and the summary table do not change meaning; the two named
    /// counters say *which* drop happened (AUDIT-LINK-FULL L13).
    pub frames_skipped: AtomicU64,
    /// Pictures the one-frame hand-over slot was still holding when the engine offered the next
    /// one: the encoder never asked for this picture (it had not picked the previous one up yet).
    /// The frame never got a sequence number, so nothing downstream expects it. Half of
    /// [`SenderStats::frames_skipped`] (AUDIT-LINK-FULL L13, the "the consumer never asked" event).
    pub frames_skipped_in_flight: AtomicU64,
    /// Pictures that had already been queued for an encode worker and were displaced by a newer
    /// picture because the JPEG job queue ([`JPEG_JOB_QUEUE`]) was full. The dropped sequence is
    /// answered with an empty entry so the wire order still advances. The other half of
    /// [`SenderStats::frames_skipped`] (AUDIT-LINK-FULL L13, the "queued picture replaced" event).
    pub frames_encode_shed: AtomicU64,
    /// FFmpeg Hardware path: frames not fed to the encoder because the picture had not changed.
    /// A still image used to be re-encoded at the full Link frame rate; now only the once-a-second
    /// refresh (and real changes) reach FFmpeg, so this counts the work that no longer happens.
    pub frames_static_skipped: AtomicU64,
    pub bytes_sent: AtomicU64,
    /// JPEG quality the encoder is using **right now**: the user's setting, or below it while the
    /// adaptive controller backs off under congestion (AUDIT-LINK-FULL L11).
    pub quality: AtomicU32,
    pub kbps: AtomicU32,

    /// Bytes **accepted by the record layer** (framing included), summed over clients, counted by the
    /// writer threads when `MessageWriter::send` returned (AUDIT-LINK-FULL L11).
    /// [`SenderStats::bytes_sent`] is what the broadcaster *offered*; this is what the writer took —
    /// the numerator of the bandwidth estimate, and the number that falls when a socket blocks.
    ///
    /// The record layer batches: an audio record is staged until the next picture (or the 20 ms hold /
    /// the 64 KB cap), so at any instant `staged_bytes` is the part of this count that is not yet on
    /// the wire. The cumulative count is unchanged at quiescence; the instant lags by the staged
    /// batch. (The staged figure also carries each record's 16-byte AEAD tag on an encrypted link,
    /// which this counter has never included, so the difference is a tag per staging record.)
    pub wire_bytes: AtomicU64,
    /// Record bytes the writer has accepted but **not yet written to the socket**: the record layer
    /// stages an audio record until the next picture (or `protocol::BATCH_MAX_HOLD` /
    /// `protocol::BATCH_MAX_BYTES`). Summed over clients and updated per message, so it is a **live**
    /// gauge, not the 1 Hz sample [`SenderStats::queue_bytes`] is.
    ///
    /// A **picture is never staged**: every `VIDEO`/`STREAM`/`REPEAT` record closes the batch and is
    /// written by the same `send`, so there is no "a frame is staged" state to publish. What is staged
    /// is audio plus its framing/tag, and it is exactly what [`SenderStats::queue_bytes`] stopped
    /// counting when the record left the ordered queue — so `queue_bytes + staged_bytes` is the honest
    /// app-side backlog, and `wire_bytes` minus it is what has been written (short by the AEAD tags
    /// `wire_bytes` has never counted).
    ///
    /// **Not** part of the congestion classifier: [`SenderStats::ordered_queue_frac`] deliberately
    /// ignores it. A staged batch is normal batching (≤ 64 KB, typically one or two 10 ms audio
    /// chunks), and summing that across up to four clients into a budget that is per client would make
    /// a healthy link look congested.
    pub staged_bytes: AtomicU64,
    /// The deepest one client's staged batch seen since start, bytes (live, like
    /// [`SenderStats::staged_bytes`]; the per-client analogue of `queue_bytes_max`).
    pub staged_bytes_max: AtomicU64,
    /// The last window's wire rate, kbit/s, summed over clients.
    pub wire_kbps: AtomicU32,
    /// The sender's bandwidth estimate: smoothed per-client wire rate, kbit/s (1 Hz EWMA of
    /// [`SenderStats::wire_bytes`] over the connected clients). L11's missing number.
    pub estimate_kbps: AtomicU32,
    /// Longest a single record write blocked in the last window, ms. The socket's own congestion
    /// signal, and what the adaptive controller reads.
    pub write_stall_ms: AtomicU32,
    /// Accumulator for [`SenderStats::write_stall_ms`]: the longest single write of the current
    /// window, µs. The bandwidth meter reads and resets it once a second.
    pub max_write_us: AtomicU64,
    /// The user's requested JPEG quality (the setting).
    pub quality_target: AtomicU32,
    /// The lowest quality the adaptive controller may use at the current target
    /// ([`adaptive_quality_floor`]): `target - 25`, never below [`QUALITY_FLOOR`], never above the
    /// target.
    pub quality_floor: AtomicU32,
    /// Controller transitions since start: steps down under congestion, steps back up in recovery.
    /// A soak can see a link that hunts instead of settling by comparing the two.
    pub quality_down_steps: AtomicU64,
    pub quality_up_steps: AtomicU64,
    /// JPEGs made straight from the GPU's YCbCr (no BGRA read-back, no colour conversion).
    pub frames_from_gpu_yuv: AtomicU64,
    /// JPEGs that could **not** take that path and were encoded from a BGRA copy instead: the GPU's
    /// YCbCr is not at the Link's size/layout (a different target size, video-range planes, no GPU
    /// YCbCr), or another consumer needed the canvas pass. A scaled or 4:4:4 Link *does* take the
    /// path now (L3), so a rising count means the fallback, not the geometry. AUDIT-LINK-FULL L3:
    /// the complement of [`SenderStats::frames_from_gpu_yuv`], so "is this link really zero-copy?"
    /// has an answer instead of being inferred from a bandwidth number.
    pub frames_from_bgra: AtomicU64,
    /// Times the JPEG encode orderer gave up on a sequence number that was never answered (L16).
    /// One event means one picture was never sent and the rest kept moving, instead of the picture
    /// freezing for every receiver while the sender still answered PINGs.
    pub orderer_stalls: AtomicU64,

    /// The encode scratch of a **static** Link (HUNT-RSS §13), which used to stay allocated for the
    /// life of the session: `JpegEncoder`'s JPEG-ready YCbCr plus compressed-output buffers - the
    /// planar half is 1.5 bytes a pixel, but turbojpeg's own worst-case output buffer
    /// (`tj3JPEGBufSize`) is **6 bytes a pixel** at 4:2:0, so a worker holds **15.56 MB at 1080p**
    /// (218 MB on the 14-worker default, 387 at 1440p, 871 at 4K; the audit's 87/155/348 MB estimate
    /// counted only 1.5 B/px for the output) - and, on a lossless link, the chunk XOR/LZ4 buffers.
    ///
    /// `encoder_scratch_bytes` is the **current** gauge, every encoder summed (a link is one codec,
    /// so in practice it is the JPEG workers or the single lossless thread); the release is
    /// observable rather than assumed: `encoder_idle_releases` counts idle edges that released
    /// (JPEG: one token per worker; lossless: one inline drop), `encoder_scratch_released` the
    /// workers that dropped something, `encoder_scratch_bytes_released` what they dropped
    /// (cumulative) and `encoder_scratch_reacquired` the workers that had to allocate again on the
    /// resume.
    pub encoder_scratch_bytes: AtomicU64,
    pub encoder_idle_releases: AtomicU64,
    pub encoder_scratch_released: AtomicU64,
    pub encoder_scratch_bytes_released: AtomicU64,
    pub encoder_scratch_reacquired: AtomicU64,
    /// Lossless only: buffers (the reference picture and the chunk scratch) and bytes dropped by the
    /// idle release. Bytes exclude a reference picture still shared with the engine, which frees
    /// nothing when the encoder lets it go.
    pub encoder_lossless_buffers_released: AtomicU64,
    pub encoder_lossless_bytes_released: AtomicU64,

    /// The ordered-queue cap this Link runs with, in bytes: `queue_budget(&SenderConfig)` at start
    /// (2 s of video + 1 s of audio on a hardware Link, 2 s of PCM on JPEG/lossless, minimum 64 KB).
    /// A client whose `queue_bytes` passes this is cut (`queue_cuts`). Published so a UI or soak can
    /// compare the gauge against the real budget instead of re-deriving it.
    pub queue_budget_bytes: AtomicU64,
    /// Wire codec kind, in [`CodecKind::as_u8`] form; `0` until the sender is started.
    pub codec_kind: AtomicU8,
    /// JPEG: 4:4:4 chroma instead of 4:2:0.
    pub full_chroma: AtomicBool,
    /// Wire picture width, pixels (0 until started).
    pub width: AtomicU32,
    /// Wire picture height, pixels (0 until started).
    pub height: AtomicU32,
    /// Advertised frame rate, frames per second (0 until started).
    pub fps: AtomicU32,

    /// Bytes waiting for each client's writer in the ordered queue (audio, the Hardware codec's
    /// MPEG-TS, PONGs), summed over clients. **Sampled once a second** by the bandwidth meter
    /// (see `sample_queues`), so it is a gauge, not a per-message counter; the depth that bounds a
    /// slow receiver is still the client's own `queued` atomic. Lets the soak/UI tell a sender
    /// backlog from a receiver backlog. Unit: bytes.
    ///
    /// This is **only the app-level queue**. The kernel holds more that the app can neither count
    /// nor drop ([`SenderStats::kernel_sndbuf_bytes`] + the peer's receive buffer), so the honest
    /// worst case is `queue_bytes + kernel_sndbuf + peer recv buffer` — see `protocol::socket_buffers`.
    pub queue_bytes: AtomicU64,
    /// Highest depth one client's ordered queue reached in a sample, in bytes (the max the audit
    /// asks for alongside the sum). Unit: bytes.
    pub queue_bytes_max: AtomicU64,
    /// Video pictures waiting in the per-client drop-newest deques (at most [`VIDEO_QUEUE`] each),
    /// summed over clients. Sampled as above. Unit: frames.
    pub queue_frames: AtomicU32,
    /// Highest summed video-deque depth seen in a sample. Unit: frames.
    pub queue_frames_max: AtomicU32,
    /// Clients cut because their ordered queue passed [`queue_budget`] (each cut is a disconnect
    /// the receiver sees). Counts alongside [`SenderStats::frames_dropped`].
    pub queue_cuts: AtomicU64,
    /// The **kernel** send buffer of the newest accepted connection, bytes, as the OS reports it
    /// (AUDIT-LINK-FULL L1). Published so a UI/soak can print the real backlog bound instead of
    /// assuming [`SenderStats::queue_bytes`] is all of it. This is capacity, not occupancy: no TCP
    /// stack exposes "bytes queued in the kernel", so the honest statement is
    /// `queue_bytes + kernel_sndbuf_bytes + the receiver's receive buffer ≤ worst-case backlog`.
    /// 0 until a receiver has connected (or where the platform cannot report it).
    pub kernel_sndbuf_bytes: AtomicU64,
    /// The same connection's kernel receive buffer (what the peer may have in flight towards us).
    pub kernel_rcvbuf_bytes: AtomicU64,
}

impl SenderStats {
    /// The ordered queue as a fraction of the ordered-queue budget — the congestion classifier's
    /// input (AUDIT-LINK-FULL L11).
    ///
    /// **Staged record bytes are deliberately excluded** ([`SenderStats::staged_bytes`]): they are an
    /// audio record waiting for the next picture (≤ 64 KB per client, normally one or two 10 ms
    /// chunks), which is normal batching, not evidence that the socket is blocking. The classifier
    /// compares a sum over clients with a **per-client** budget, so folding up to four clients' staged
    /// batches in could cross the 50 % line with nothing wrong; the staged gauge is published
    /// separately so `queue_bytes + staged_bytes` still shows the real app backlog. This function is
    /// the single place that decision lives, so it can be pinned by a test.
    pub fn ordered_queue_frac(&self, budget: u64) -> f64 {
        self.queue_bytes.load(Ordering::Relaxed) as f64 / budget.max(1) as f64
    }

    /// The codec facts this sender was started with, or `None` before [`LinkSender::start`] published
    /// them. Cheap: five relaxed atomic loads; read it from a UI timer, not the send path.
    pub fn codec(&self) -> Option<SenderCodec> {
        Some(SenderCodec {
            kind: CodecKind::from_u8(self.codec_kind.load(Ordering::Relaxed))?,
            full_chroma: self.full_chroma.load(Ordering::Relaxed),
            width: self.width.load(Ordering::Relaxed),
            height: self.height.load(Ordering::Relaxed),
            fps: self.fps.load(Ordering::Relaxed),
        })
    }

    /// Keeps the summed current-scratch gauge in step with **this worker's** contribution. Each
    /// worker owns one `reported` value and only ever sends its own delta, so the atomic stays exact
    /// without a lock on the encode path (the receiver's `note_decoder_pool` shape).
    pub(crate) fn note_encoder_scratch(&self, reported: &mut u64, now: u64) {
        if now >= *reported {
            self.encoder_scratch_bytes
                .fetch_add(now - *reported, Ordering::Relaxed);
        } else {
            self.encoder_scratch_bytes
                .fetch_sub(*reported - now, Ordering::Relaxed);
        }
        *reported = now;
    }

    /// One worker dropped its scratch between jobs (HUNT-RSS §13).
    pub(crate) fn record_encoder_scratch_release(&self, bytes: usize) {
        if bytes > 0 {
            self.encoder_scratch_released
                .fetch_add(1, Ordering::Relaxed);
            self.encoder_scratch_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// The lossless encoder dropped its chunk scratch and reference picture.
    pub(crate) fn record_lossless_scratch_release(&self, buffers: usize, bytes: usize) {
        if buffers > 0 {
            self.encoder_lossless_buffers_released
                .fetch_add(buffers as u64, Ordering::Relaxed);
            self.encoder_lossless_bytes_released
                .fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }

    /// One line with the sender counters, matching the receiver's [`crate::ReceiverStats::stats_line`]
    /// for the `FERROUS_PERF_LOG` timer. Formats (allocates) only when called.
    pub fn stats_line(&self) -> String {
        format!(
            "clients {} | joins {} | sent {} dropped {} skipped {} (in-flight {} shed {}) static {} | {} kbps | quality {} of {} (floor {}, steps {}/{}) | wire {} kbps (est {} kbps/client, stall {} ms) | queue {} KB (max/client {} KB) / {} video (max {}) | staged {} KB (max/client {} KB) | kernel buffers {} / {} KB | gpu-yuv {} bgra {} | orderer stalls {} | scratch {:.1} MB now, released {} worker(s) ({:.1} MB) in {} episode(s), reacquired {} | lossless scratch released {} buffer(s) ({:.1} MB)",
            self.clients.load(Ordering::Relaxed),
            self.connections.load(Ordering::Relaxed),
            self.frames_sent.load(Ordering::Relaxed),
            self.frames_dropped.load(Ordering::Relaxed),
            self.frames_skipped.load(Ordering::Relaxed),
            self.frames_skipped_in_flight.load(Ordering::Relaxed),
            self.frames_encode_shed.load(Ordering::Relaxed),
            self.frames_static_skipped.load(Ordering::Relaxed),
            self.kbps.load(Ordering::Relaxed),
            self.quality.load(Ordering::Relaxed),
            self.quality_target.load(Ordering::Relaxed),
            self.quality_floor.load(Ordering::Relaxed),
            self.quality_down_steps.load(Ordering::Relaxed),
            self.quality_up_steps.load(Ordering::Relaxed),
            self.wire_kbps.load(Ordering::Relaxed),
            self.estimate_kbps.load(Ordering::Relaxed),
            self.write_stall_ms.load(Ordering::Relaxed),
            self.queue_bytes.load(Ordering::Relaxed) / 1024,
            self.queue_bytes_max.load(Ordering::Relaxed) / 1024,
            self.queue_frames.load(Ordering::Relaxed),
            self.queue_frames_max.load(Ordering::Relaxed),
            self.staged_bytes.load(Ordering::Relaxed) / 1024,
            self.staged_bytes_max.load(Ordering::Relaxed) / 1024,
            self.kernel_sndbuf_bytes.load(Ordering::Relaxed) / 1024,
            self.kernel_rcvbuf_bytes.load(Ordering::Relaxed) / 1024,
            self.frames_from_gpu_yuv.load(Ordering::Relaxed),
            self.frames_from_bgra.load(Ordering::Relaxed),
            self.orderer_stalls.load(Ordering::Relaxed),
            self.encoder_scratch_bytes.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.encoder_scratch_released.load(Ordering::Relaxed),
            self.encoder_scratch_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            self.encoder_idle_releases.load(Ordering::Relaxed),
            self.encoder_scratch_reacquired.load(Ordering::Relaxed),
            self.encoder_lossless_buffers_released.load(Ordering::Relaxed),
            self.encoder_lossless_bytes_released.load(Ordering::Relaxed) as f64 / 1_000_000.0,
        )
    }
}

/// One receiver's outgoing queues.
///
/// Video goes through a one-frame slot: a new frame replaces one that hasn't
/// been sent yet, so a receiver that falls behind gets the newest picture
/// instead of a growing backlog (that backlog was what made latency climb to
/// hundreds of milliseconds). Everything else (audio, pongs, the hardware
/// codec's byte stream) is queued in order, bounded by [`queue_budget`].
struct Client {
    tx: Sender<Arc<Vec<u8>>>,
    queued: Arc<AtomicU64>,
    video: Arc<Mutex<std::collections::VecDeque<Arc<Vec<u8>>>>>,
    wake: Sender<()>,
    /// Set false by this client's reader/writer thread when the connection ends, so a dead
    /// receiver stops counting toward [`MAX_CLIENTS`] even while no frame or audio is being sent
    /// to notice its closed socket (a static Hardware link can now go a whole second without a
    /// stream message).
    alive: Arc<AtomicBool>,
    /// This receiver has nothing a delta or a "same as before" could refer to: it just joined, or
    /// missed a delta. It gets nothing until the next picture that stands on its own.
    needs_key: bool,
    /// Hardware stream: hasn't been given a join yet. It is served the retained join
    /// ([`JOIN_DVR`]: tables + the newest keyframe and everything since it) on the next
    /// chunk — a decoder joining mid-GOP shows nothing until then.
    stream_wait: bool,
    stream: TcpStream,
}

/// Bytes per second of the Link's PCM audio (48 kHz stereo, 16-bit): 192,000.
const AUDIO_BYTES_PER_SEC: u64 = 48_000 * 2 * 2;

/// How much may wait in a receiver's ordered queue before it is cut: for a Hardware link **2 s of
/// its video plus 1 s of audio**; for JPEG/Lossless only audio uses this queue, so **2 s of PCM**.
/// Only what cannot be dropped or reordered is queued here (the Hardware codec's MPEG-TS, audio
/// and PONGs); JPEG/Lossless video uses [`VIDEO_QUEUE`]'s drop-newest slot and never counts
/// against this. The old 48 MB cap was ~19 s of video at 20 Mbps: a merely slow receiver kept
/// showing 19-second-old pictures before it was disconnected. At ~2-3 s it is cut (and reconnects,
/// waiting for a keyframe via `stream_wait`) while its picture is still nearly live. VBR averages
/// near the configured bitrate over a window this long.
fn queue_budget(cfg: &SenderConfig) -> u64 {
    let audio = if cfg.audio { AUDIO_BYTES_PER_SEC } else { 0 };
    let budget = match &cfg.codec {
        LinkCodec::Hardware { bitrate_kbps, .. } => {
            let kbps = *bitrate_kbps;
            kbps.max(1) as u64 * 1000 / 8 * 2 + audio
        }
        // No stream shares the ordered queue: just audio (and a handful of PONGs), so 2 s of PCM.
        _ => audio * 2,
    };
    budget.max(64 * 1024)
}

/// Publishes the fixed per-session facts (codec, wire size, fps, ordered-queue budget) into
/// [`SenderStats`]. Split out of [`LinkSender::start`] so the publication itself is testable without
/// binding a port or spawning encoder threads.
fn publish_facts(stats: &SenderStats, cfg: &SenderConfig, queue_budget: u64) {
    stats
        .queue_budget_bytes
        .store(queue_budget, Ordering::Relaxed);
    stats
        .codec_kind
        .store(codec_kind(&cfg.codec).as_u8(), Ordering::Relaxed);
    stats.full_chroma.store(
        matches!(
            &cfg.codec,
            LinkCodec::Jpeg {
                full_chroma: true,
                ..
            }
        ),
        Ordering::Relaxed,
    );
    stats.width.store(cfg.width, Ordering::Relaxed);
    stats.height.store(cfg.height, Ordering::Relaxed);
    stats.fps.store(cfg.fps, Ordering::Relaxed);
    // L11/L14: the quality the encoder starts with, the user's setting and the adaptive band's floor,
    // so a UI can say "85 of 92 (floor 67)" from the first tick.
    if let LinkCodec::Jpeg { quality, .. } = &cfg.codec {
        stats.quality.store(*quality as u32, Ordering::Relaxed);
        stats
            .quality_target
            .store(*quality as u32, Ordering::Relaxed);
        stats
            .quality_floor
            .store(adaptive_quality_floor(*quality) as u32, Ordering::Relaxed);
    }
}

/// FFmpeg Hardware path: how often an unchanged picture is re-sent. One per second keeps the
/// stream from going silent and matches the JPEG/Lossless REPEAT refresh and the in-process
/// encoder's 1 s keyframe, so a decoder that joined at a keyframe keeps getting pictures.
const STATIC_REFRESH: Duration = Duration::from_secs(1);

/// A static Link still keeps its encode scratch: `JpegEncoder`'s JPEG-ready YCbCr plus turbojpeg's
/// worst-case output buffer - **15.56 MB a worker at 1080p** (3.11 planar + 12.44 output), so
/// **218 MB** on the 14-worker default, 387 MB at 1440p and about 871 MB at 4K (four times the
/// pixels, arithmetic) - plus the lossless encoder's chunk buffers (HUNT-RSS §13; its 87/155/348 MB
/// estimate undercounted the output buffer at 1.5 bytes a pixel where turbojpeg's guarantee is 6). It
/// is released once **no JPEG job has been dispatched for this long** - a repeat is not a job, so a
/// static scene reaches it and a changing one does not. Above the 1 s `STATIC_REFRESH`/REPEAT
/// cadence, so a scene that changes once a second (a clock) never fires it.
const SCRATCH_IDLE_AFTER: Duration = Duration::from_secs(2);
/// The release is bounded: whatever the edge does, at most one per this interval.
const SCRATCH_MIN_INTERVAL: Duration = Duration::from_secs(10);
/// A job that arrives this soon after a release means the scene was slow, not idle. The next
/// threshold doubles (2 -> 4 -> 8 -> 16 -> 30 s), so a scene that changes every few seconds pays
/// for **at most one** release and then never fires again while it keeps changing.
const SCRATCH_CHURN_WINDOW: Duration = Duration::from_secs(10);
/// The backoff's ceiling: a scene idle for this long is released whatever it did before. The
/// threshold never resets by itself - only proven churn raises it - so the bound holds for the
/// whole session.
const SCRATCH_IDLE_AFTER_MAX: Duration = Duration::from_secs(30);

/// When to give a static Link's encode scratch back, and how not to thrash doing it.
///
/// The signal is the dispatcher's own `last_job`: the instant a **real picture** (not a `REPEAT`,
/// not the 1 s static refresh) was last handed to an encode worker. The dispatcher wakes on every
/// pushed frame, so a static scene evaluates [`ScratchIdle::poll`] at the source's own rate and the
/// edge fires within one frame of the threshold. Kept as a plain struct with the time passed in,
/// so the policy is unit-tested without sleeping and without a fake clock.
#[derive(Debug)]
struct ScratchIdle {
    last_job: Instant,
    idle_after: Duration,
    was_idle: bool,
    last_release: Option<Instant>,
    /// A release fired and no picture has been dispatched since. The next job decides whether that
    /// release was churn (it came too soon to have paid for itself).
    released: bool,
}

impl ScratchIdle {
    fn new(now: Instant) -> Self {
        Self {
            last_job: now,
            idle_after: SCRATCH_IDLE_AFTER,
            was_idle: false,
            last_release: None,
            released: false,
        }
    }

    /// A real picture went to a worker: the quiet clock restarts. If it was the first picture after
    /// a release and it came within [`SCRATCH_CHURN_WINDOW`], the scene was not idle, just slow, so
    /// the next threshold doubles (capped). A job with no release before it changes nothing, and a
    /// job long after a release leaves the threshold alone (that release saved real memory).
    fn job(&mut self, now: Instant) {
        if self.released {
            if self
                .last_release
                .is_some_and(|t| now.saturating_duration_since(t) < SCRATCH_CHURN_WINDOW)
            {
                self.idle_after = (self.idle_after * 2).min(SCRATCH_IDLE_AFTER_MAX);
            }
            self.released = false;
        }
        self.last_job = now;
        self.was_idle = false;
    }

    /// Called on a wake that dispatched **no** job (a repeat): true exactly on the idle edge, and
    /// only when the bounded policy allows the release.
    fn poll(&mut self, now: Instant) -> bool {
        let idle = now.saturating_duration_since(self.last_job) >= self.idle_after;
        if !idle || self.was_idle {
            return false;
        }
        if self
            .last_release
            .is_some_and(|t| now.saturating_duration_since(t) < SCRATCH_MIN_INTERVAL)
        {
            // Cooling down from the previous episode: ask again on the next wake, do not latch
            // `was_idle`, or a long idle that starts inside the cooldown would never release.
            return false;
        }
        self.was_idle = true;
        self.released = true;
        self.last_release = Some(now);
        true
    }
}

/// Video frames that may wait for one receiver (about 50 ms at 60 fps).
/// A momentary network hiccup is absorbed without losing a frame; a
/// receiver further behind sheds its oldest frames instead of piling up lag.
const VIDEO_QUEUE: usize = 3;

/// JPEG pictures that may wait for an encoder worker: two frames (about 33 ms at 60 fps).
///
/// The old `workers * 2` jobs (32 on a 16-worker box) meant that once the workers were permanently
/// slower than the source the queue sat full and every picture waited behind up to `2 × workers`
/// others: the delay through the encoder settled at `2 × workers ÷ achieved fps` (~1 s at 30 fps)
/// while nothing dropped the stale jobs. Two queued frames bound that wait to a couple of encode
/// periods; the queue drops the oldest picture instead of growing. JPEG frames are independent, so
/// this is safe for the codec; `link-order` keeps the wire order (see [`push_jpeg_job`]).
const JPEG_JOB_QUEUE: usize = 2;

/// One picture waiting to be JPEG-encoded.
struct JpegJob {
    seq: u64,
    ts: u64,
    frame: VideoFrame,
    quality: u8,
    /// A client joined (or the encoder restarted): this picture is the refresh that client needs to
    /// see, so the trimmer never drops it. (Dropping it would leave a new receiver waiting for the
    /// static refresh's next real picture, up to a second.)
    must_send: bool,
}

/// Count one picture the sender's newest-wins hand-over dropped: the frame channel's single slot
/// still held the previous picture, so the encoder never asked for this one (L13). The total moves
/// with the named counter so `frames_skipped` stays the sum the soak gates on.
fn record_ingest_skip(stats: &SenderStats) {
    stats
        .frames_skipped_in_flight
        .fetch_add(1, Ordering::Relaxed);
    stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
}

/// Count one picture the JPEG job queue shed: it had already been queued for a worker and a newer
/// picture displaced it at the cap (L13). The total moves here too.
fn record_encode_shed(stats: &SenderStats) {
    stats.frames_encode_shed.fetch_add(1, Ordering::Relaxed);
    stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
}

/// Queues `job` for an encoder worker, dropping the **oldest droppable** picture when more than
/// [`JPEG_JOB_QUEUE`] are waiting. Returns the dropped job, whose sequence still has to be answered
/// with an empty entry (`link-order` skips it) so `next` advances.
///
/// Why this cannot reorder: each job keeps the sequence it was dispatched with, the orderer emits
/// strictly by sequence from its `BTreeMap`, and a dropped job is answered rather than removed
/// silently. Why it cannot freeze a receiver: JPEG pictures are independent, the newest two are
/// kept, and the join refresh is protected by `must_send`.
///
/// One corner is deliberate: when every waiting job older than the new one is a `must_send`
/// refresh (a burst of clients joining), the new picture is the only droppable job and is the one
/// dropped. The refresh wins over a picture nobody has asked for yet; the queue may exceed the cap
/// while all waiting jobs are protected instead of dropping a refresh.
fn push_jpeg_job(queue: &mut std::collections::VecDeque<JpegJob>, job: JpegJob) -> Option<JpegJob> {
    queue.push_back(job);
    if queue.len() <= JPEG_JOB_QUEUE {
        return None;
    }
    // The oldest non-protected job is the stalest picture; keep the newer ones.
    let at = queue.iter().position(|j| !j.must_send)?;
    queue.remove(at)
}

/// How a video message may be treated when a receiver is behind.
#[derive(Clone, Copy, PartialEq)]
enum Video {
    /// Independent frame (JPEG): replace whatever is waiting.
    Independent,
    /// Lossless: a keyframe, or a delta that only makes sense after the
    /// previous frame.
    Key,
    Delta,
    /// "Same picture as before": never displaces a frame still waiting.
    Repeat,
}

type Clients = Arc<Mutex<Vec<Client>>>;

pub struct LinkSender {
    pub port: u16,
    /// Loopback address of this sender's own listener, used to wake a blocked accept on stop (C14).
    wake_addr: SocketAddr,
    pub stats: Arc<SenderStats>,
    /// See [`queue_budget`]: the ordered-queue cap for this codec/bitrate. It moves with a hot
    /// audio on/off ([`LinkSender::apply`]) because audio is part of the budget.
    queue_budget: Arc<AtomicU64>,
    frames: Sender<(VideoFrame, u64)>,
    clients: Clients,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    encoder_proc: Option<Arc<Mutex<Child>>>,
    external: Option<Sender<Vec<u8>>>,
    /// The config this sender was started with (and that [`LinkSender::apply`] diffs against). Behind
    /// a mutex only because `apply` is `&self`: a sender lives in an `Arc` shared with the engine's
    /// audio feed and its stats readers.
    config: Mutex<SenderConfig>,
    /// JPEG only: the user's quality and the adaptive controller's effective value (L11/L14).
    quality: Option<Arc<QualityState>>,
    /// Audio on/off, checked per chunk so it can change under live receivers (L14).
    audio: Arc<AtomicBool>,
}

/// Reads the chunks sent through a channel as one byte stream (the in-process encoder's MPEG-TS).
struct ChanReader {
    rx: crossbeam_channel::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    /// The sender is shutting down: end the stream even though the encoder still holds the channel
    /// open (waiting on it forever deadlocked every Link restart: the encoder only stops once this
    /// reader is gone, and the restart waited for this reader).
    stop: Arc<AtomicBool>,
}

impl std::io::Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(0);
            }
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// How long the JPEG orderer waits for a missing sequence number before it gives up on it (L16).
/// Pictures are encoded in a handful of milliseconds, so a second of silence means the worker that
/// took that picture is gone (panic, allocation failure) and no later `seq` will ever answer it.
const ORDERER_STALL: Duration = Duration::from_secs(1);
/// How often the orderer wakes while no encode completes, so a stall is noticed without traffic.
const ORDERER_TICK: Duration = Duration::from_millis(100);
/// HUNT-LOGGING #8: the encode orderer's stall line is logged once per window, not per stall —
/// every stall is still counted (`orderer_stalls`), and the line carries the cumulative count, so
/// a suppressed line loses no evidence. The first stall logs immediately; a persistently missing
/// picture would otherwise write one line per [`ORDERER_STALL`].
const ORDERER_STALL_WARN: Duration = Duration::from_secs(5);

/// Puts encoded JPEGs back in dispatch order, and gives up on a sequence that never arrives.
///
/// AUDIT-LINK-FULL L16: this used to block on `next` for ever, so one lost `seq` stopped every
/// receiver's picture while the sender kept listening and answering PINGs — a freeze with no
/// watchdog. JPEG pictures are independent, so skipping the missing one is safe and invisible
/// beyond the dropped picture itself (counted as `orderer_stalls`).
struct SenderOrderer {
    pending: std::collections::BTreeMap<u64, (Vec<u8>, Video)>,
    next: u64,
    last_advance: Instant,
    stalls: u64,
}

impl SenderOrderer {
    fn new() -> Self {
        Self {
            pending: Default::default(),
            next: 0,
            last_advance: Instant::now(),
            stalls: 0,
        }
    }

    /// Takes one encoded picture and returns what is ready to broadcast, in order.
    fn push(&mut self, seq: u64, body: Vec<u8>, kind: Video) -> Vec<(Vec<u8>, Video)> {
        self.pending.insert(seq, (body, kind));
        self.drain()
    }

    fn drain(&mut self) -> Vec<(Vec<u8>, Video)> {
        let mut out = Vec::new();
        while let Some(item) = self.pending.remove(&self.next) {
            self.next += 1;
            out.push(item);
        }
        if !out.is_empty() {
            self.last_advance = Instant::now();
        }
        out
    }

    fn stalled_for(&self, now: Instant) -> Option<Duration> {
        let waited = now.saturating_duration_since(self.last_advance);
        (!self.pending.is_empty() && waited >= ORDERER_STALL).then_some(waited)
    }

    /// Skips the missing sequence number(s); returns `(skipped, stall count)`.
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

fn codec_kind(c: &LinkCodec) -> CodecKind {
    match c {
        LinkCodec::Jpeg { .. } => CodecKind::Jpeg,
        LinkCodec::Lossless => CodecKind::Lossless,
        LinkCodec::Hardware { .. } => CodecKind::Stream,
    }
}

/// Queues `body` for every receiver, in order, without blocking. Only a
/// receiver that has stalled (over its [`queue_budget`]) is dropped.
fn broadcast(clients: &Clients, stats: &SenderStats, budget: u64, body: Vec<u8>) {
    let body = Arc::new(body);
    let len = body.len() as u64;
    let mut cs = clients.lock();
    cs.retain(|c| {
        if !c.alive.load(Ordering::Relaxed) {
            return false;
        }
        let behind = c.queued.load(Ordering::Relaxed);
        if behind > budget {
            log::warn!(
                "Ferrous Link: a receiver stopped reading ({} KB queued, over the {} KB budget); \
                 disconnecting it so it rejoins on a fresh keyframe",
                behind / 1024,
                budget / 1024
            );
            stats.queue_cuts.fetch_add(1, Ordering::Relaxed);
            let _ = c.stream.shutdown(Shutdown::Both);
            return false;
        }
        c.queued.fetch_add(len, Ordering::Relaxed);
        if c.tx.send(body.clone()).is_err() {
            return false;
        }
        stats.bytes_sent.fetch_add(len, Ordering::Relaxed);
        true
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
}

/// The retained join's bound: tables + one GOP of packets. A GOP is `fps × keyframe_interval`
/// *frames*, and on a static scene those frames arrive at the refresh cadence (1 Hz), so a
/// keyframe can be tens of seconds of wall time away — the DVR is what makes a mid-GOP
/// joiner's wait one chunk instead of one GOP. The bound is defensive (an encoder cadence
/// that never produces a keyframe must not grow it without limit); exceeding it drops the
/// DVR, degrading to waiting for the next keyframe, which is what the code did before the
/// DVR existed.
const JOIN_DVR_MAX: usize = 32 * 1024 * 1024;

/// Sends a chunk of the hardware stream. Receivers that have just joined get the retained
/// join ([`JOIN_DVR`]) instead of a bare chunk: a decoder cannot start mid-GOP, so it is
/// served the tables + the newest keyframe and everything since it, and its next chunk
/// continues from there without a gap. `join` is `None` until the stream's first keyframe
/// has been seen.
fn broadcast_stream(
    clients: &Clients,
    stats: &SenderStats,
    budget: u64,
    all: Vec<u8>,
    join: Option<&[u8]>,
) {
    let all = Arc::new(protocol::frame(kind::STREAM, &all));
    let mut cs = clients.lock();
    cs.retain_mut(|c| {
        if !c.alive.load(Ordering::Relaxed) {
            return false;
        }
        let behind = c.queued.load(Ordering::Relaxed);
        if behind > budget {
            // The ordered stream cannot be trimmed without breaking the decoder, so the slow
            // client is cut instead; its reconnect is served the retained join (`stream_wait`).
            log::warn!(
                "Ferrous Link: a receiver fell behind the live stream ({} KB queued, over the {} \
                 KB budget); disconnecting it so it rejoins from the retained keyframe",
                behind / 1024,
                budget / 1024
            );
            stats.queue_cuts.fetch_add(1, Ordering::Relaxed);
            let _ = c.stream.shutdown(Shutdown::Both);
            return false;
        }
        let body = if c.stream_wait {
            match join {
                Some(j) => {
                    c.stream_wait = false;
                    // The join leaves as one message with its own stamp, exactly like the
                    // keyframe-carrying chunk's join it replaces.
                    let mut v = protocol::now_us().to_be_bytes().to_vec();
                    v.extend_from_slice(j);
                    Arc::new(protocol::frame(kind::STREAM, &v))
                }
                None => return true,
            }
        } else {
            all.clone()
        };
        c.queued.fetch_add(body.len() as u64, Ordering::Relaxed);
        stats
            .bytes_sent
            .fetch_add(body.len() as u64, Ordering::Relaxed);
        c.tx.send(body).is_ok()
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
}

/// Queues a video frame for every receiver (see [`VIDEO_QUEUE`]).
/// Returns true if any receiver needs a keyframe (lossless only).
fn broadcast_video(clients: &Clients, stats: &SenderStats, body: Vec<u8>, kind: Video) -> bool {
    let body = Arc::new(body);
    let len = body.len() as u64;
    let mut want_key = false;
    let mut cs = clients.lock();
    cs.retain_mut(|c| {
        if !c.alive.load(Ordering::Relaxed) {
            return false;
        }
        if matches!(kind, Video::Delta | Video::Repeat) && c.needs_key {
            // A delta is useless until it has a keyframe, and "the same as before" is not true for a
            // receiver that missed what came before.
            want_key = true;
            return true;
        }
        let dropped = {
            let mut q = c.video.lock();
            if kind == Video::Repeat && !q.is_empty() {
                return true; // the pending frame already carries the picture
            }
            if q.len() < VIDEO_QUEUE {
                q.push_back(body.clone());
                0
            } else if matches!(kind, Video::Key | Video::Delta) {
                // One picture less breaks the chain for all that wait behind it: a receiver would add
                // their differences to the wrong picture and show the result. So they all go, and it
                // goes on from this picture if that stands on its own, else from the next that does.
                let n = q.len();
                q.clear();
                if kind == Video::Key {
                    q.push_back(body.clone());
                } else {
                    c.needs_key = true;
                    want_key = true;
                }
                n
            } else {
                q.pop_front();
                q.push_back(body.clone());
                1
            }
        };
        stats
            .frames_dropped
            .fetch_add(dropped as u64, Ordering::Relaxed);
        if c.needs_key && kind == Video::Delta {
            return true; // nothing was queued
        }
        if matches!(kind, Video::Key | Video::Independent) {
            c.needs_key = false;
        }
        stats.bytes_sent.fetch_add(len, Ordering::Relaxed);
        !matches!(c.wake.try_send(()), Err(TrySendError::Disconnected(_)))
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
    want_key
}

/// Samples each client's live queue depth into [`SenderStats`] (C2).
///
/// The authoritative depths already exist per client: `queued` is the bytes in the ordered queue,
/// decremented by the client's writer as it takes messages, and `video` is the drop-newest deque of
/// pictures. Reading them once a second costs one lock of a list that holds at most [`MAX_CLIENTS`]
/// entries; it is not on the send path, allocates nothing per message, and cannot drift when a
/// client dies with messages still queued (a removed client simply stops being counted).
fn sample_queues(clients: &Clients, stats: &SenderStats) {
    let mut bytes = 0u64;
    let mut frames = 0u32;
    let mut max_bytes = 0u64;
    for c in clients.lock().iter() {
        let queued = c.queued.load(Ordering::Relaxed);
        bytes += queued;
        max_bytes = max_bytes.max(queued);
        frames += c.video.lock().len() as u32;
    }
    stats.queue_bytes.store(bytes, Ordering::Relaxed);
    stats.queue_frames.store(frames, Ordering::Relaxed);
    stats
        .queue_bytes_max
        .fetch_max(max_bytes, Ordering::Relaxed);
    stats.queue_frames_max.fetch_max(frames, Ordering::Relaxed);
}

/// Folds one client writer's staged-batch change into the sender-wide gauge.
///
/// `staged_bytes` is the sum over clients at **every instant**, not a 1 Hz sample: a staged batch
/// lives for ~10–30 ms (until the next picture, the hold or the byte cap), which a once-a-second
/// sample would usually miss. `before` is this client's contribution currently in the gauge (the
/// writer tracks it locally), so the update is exactly `after - before` — negative when a write
/// flushed. Concurrent writers only add their own deltas, so the sum stays exact.
fn account_staged(stats: &SenderStats, before: usize, after: usize) {
    if after >= before {
        stats
            .staged_bytes
            .fetch_add((after - before) as u64, Ordering::Relaxed);
    } else {
        stats
            .staged_bytes
            .fetch_sub((before - after) as u64, Ordering::Relaxed);
    }
    stats
        .staged_bytes_max
        .fetch_max(after as u64, Ordering::Relaxed);
}

/// Ports senders have just released (see [`LinkSender::start`]).
fn released() -> &'static Mutex<Vec<(u16, Instant)>> {
    static R: std::sync::OnceLock<Mutex<Vec<(u16, Instant)>>> = std::sync::OnceLock::new();
    R.get_or_init(Mutex::default)
}

impl LinkSender {
    pub fn start(cfg: SenderConfig) -> anyhow::Result<Self> {
        // The configured port, or the default one, or the next free one so
        // several links can coexist. A sender being replaced (an encoder
        // change restarts it) may not have let go of its port yet, and
        // receivers are looking for the same one, so wait for it briefly
        // rather than moving to another.
        let listener = {
            let first = if cfg.port != 0 {
                cfg.port
            } else {
                crate::DEFAULT_PORT
            };
            let mut l = None;
            let released_lately = || {
                released()
                    .lock()
                    .iter()
                    .any(|(p, t)| *p == first && t.elapsed() < Duration::from_secs(5))
            };
            let give_up = Instant::now() + Duration::from_secs(3);
            loop {
                match TcpListener::bind(("0.0.0.0", first)) {
                    Ok(x) => {
                        l = Some(x);
                        break;
                    }
                    // Only a port we just let go of is worth waiting for.
                    Err(_) if released_lately() && Instant::now() < give_up => {
                        thread::sleep(Duration::from_millis(50))
                    }
                    Err(_) => break,
                }
            }
            match l {
                Some(l) => l,
                None if cfg.port != 0 => TcpListener::bind(("0.0.0.0", cfg.port))?,
                None => (crate::DEFAULT_PORT + 1..crate::DEFAULT_PORT + 50)
                    .find_map(|p| TcpListener::bind(("0.0.0.0", p)).ok())
                    .ok_or_else(|| anyhow::anyhow!("no free port for Ferrous Link"))?,
            }
        };
        let port = listener.local_addr()?.port();
        // C14: a blocking accept, woken by a loopback connection when the sender stops. The old loop
        // polled a non-blocking listener every 30 ms, so a joining receiver waited a uniform 0-30 ms
        // (mean 15 ms) before its handshake even started. `wake_addr` is what `Drop` connects to.
        let wake_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let stats = Arc::new(SenderStats::default());
        let clients: Clients = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let force_key = Arc::new(AtomicBool::new(false));
        // The ordered queue's cap is derived from this Link's codec/bitrate (`queue_budget`). It is
        // shared because a hot audio on/off changes the audio term of that budget (L14).
        let queue_budget = Arc::new(AtomicU64::new(queue_budget(&cfg)));
        // Publish the fixed facts once, so the UI can name the codec and compare the live queue
        // gauge against the budget the sender actually enforces (AUDIT-LINK C2 / the receiver-side
        // telemetry pass).
        publish_facts(&stats, &cfg, queue_budget.load(Ordering::Relaxed));
        // A JPEG link's quality can change under live receivers (L14) and be moved by the adaptive
        // controller (L11). The other codecs have no quality knob, so they carry no state.
        let quality_state = match &cfg.codec {
            LinkCodec::Jpeg { quality, .. } => {
                Some(Arc::new(QualityState::new(*quality, adapt_enabled())))
            }
            _ => None,
        };
        // Hot-applied per chunk, instead of restarting the sender (L14).
        let audio = Arc::new(AtomicBool::new(cfg.audio));
        let perf_name = cfg.name.clone();
        // The PAKE runs per connection with fresh ephemeral secrets; the record keys are derived
        // from its session key, so a reused key (and nonce sequence) cannot happen.
        let pin = cfg.pin.clone();
        if pin.is_empty() {
            // Say it once at start, not per connection: an open link is plaintext and accepts
            // anyone on the network, which is easy to overlook because the Link panel only shows
            // a client count.
            log::warn!(
                "Ferrous Link \"{}\": no PIN set - this link is unauthenticated and unencrypted; \
                 any receiver on the network can connect. Set a PIN to require pairing.",
                cfg.name
            );
        }
        let hello = Hello {
            proto: protocol::PROTO_VERSION,
            name: cfg.name.clone(),
            width: cfg.width,
            height: cfg.height,
            fps: cfg.fps,
            codec: codec_kind(&cfg.codec),
            audio: cfg.audio,
            encrypted: !pin.is_empty(),
        };
        let mut threads = Vec::new();

        // Accept + handshake.
        {
            let (clients, stop, force_key, stats) = (
                clients.clone(),
                stop.clone(),
                force_key.clone(),
                stats.clone(),
            );
            let hello = Arc::new(hello);
            let pending = Arc::new(AtomicUsize::new(0));
            let last_warned: Arc<Mutex<std::collections::HashMap<std::net::IpAddr, Instant>>> =
                Arc::default();
            // The per-IP handshake limit the docs promise (LINK_THREAT_MODEL L-6): without it a peer
            // could retry a PIN guess as fast as it could connect, eight at a time. It counts
            // **failed** handshakes only (L4), so a receiver that reconnects quickly on a correct PIN
            // never spends its budget.
            let handshakes = Arc::new(crate::receiver::HandshakeLimiter::new());
            threads.push(thread::Builder::new().name("link-accept".into()).spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, addr)) => {
                            // C14: this is the loopback wake `Drop` sends so a blocked accept returns
                            // now rather than when the next receiver happens to connect. It is not a
                            // join: close it and leave.
                            if stop.load(Ordering::Relaxed) {
                                let _ = stream.shutdown(Shutdown::Both);
                                break;
                            }
                            stats.connections.fetch_add(1, Ordering::Relaxed);
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            if let Err(refused) = handshakes.check(addr.ip()) {
                                log::warn!("Ferrous Link: {}", refused.message(addr.ip()));
                                let _ = stream.shutdown(Shutdown::Both);
                                continue;
                            }
                            // Handshakes run off the accept thread: a peer that connects and goes quiet holds
                            // only its own (time-limited) handshake, not everyone else's. A cap keeps a flood
                            // of such peers from piling up threads.
                            if pending.fetch_add(1, Ordering::Relaxed) >= MAX_PENDING_HANDSHAKES {
                                pending.fetch_sub(1, Ordering::Relaxed);
                                continue;
                            }
                            let (hello, pin, clients, force_key, stats, in_thread, last_warned, limiter) =
                                (hello.clone(), pin.clone(), clients.clone(), force_key.clone(), stats.clone(), pending.clone(), last_warned.clone(), handshakes.clone());
                            let spawned = thread::Builder::new().name("link-handshake".into()).spawn(move || {
                                let result = handshake(stream, &hello, &pin);
                                in_thread.fetch_sub(1, Ordering::Relaxed);
                                match result {
                                    Ok((stream, rx_cipher, tx_cipher)) => {
                                        if add_client(
                                            &clients,
                                            stream,
                                            rx_cipher,
                                            tx_cipher,
                                            stats,
                                            addr,
                                            force_key.clone(),
                                        ) {
                                            log::info!("Ferrous Link: receiver {addr} connected");
                                            force_key.store(true, Ordering::Relaxed);
                                        }
                                    }
                                    Err(e) => {
                                        // A failed handshake (wrong PIN, a different build, a truncated
                                        // record) is what spends the per-IP budget; a completed one
                                        // above never does.
                                        limiter.failed(addr.ip());
                                        // A receiver that keeps retrying would log this every
                                        // couple of seconds: once a minute per address is enough.
                                        let now = Instant::now();
                                        let mut seen = last_warned.lock();
                                        seen.retain(|_, t| now - *t < Duration::from_secs(60));
                                        if seen.insert(addr.ip(), now).is_none() {
                                            let eof = e.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::UnexpectedEof);
                                            if eof {
                                                log::warn!(
                                                    "Ferrous Link: receiver {} hung up during the handshake. It is probably running a different \
                                                     Ferrous version; install the same build on both PCs. (Repeats are not logged for a minute.)",
                                                    addr.ip()
                                                );
                                            } else {
                                                log::warn!("Ferrous Link: receiver {addr} rejected: {e} (repeats are not logged for a minute)");
                                            }
                                        }
                                    }
                                }
                            });
                            if spawned.is_err() {
                                pending.fetch_sub(1, Ordering::Relaxed);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            // C14's mechanism counter: a blocking listener never gets here. This arm
                            // only runs if the accept path is polling again (see `accept_polls`).
                            stats.accept_polls.fetch_add(1, Ordering::Relaxed);
                            thread::sleep(Duration::from_millis(30))
                        }
                        Err(_) => thread::sleep(Duration::from_millis(200)),
                    }
                }
            })?);
        }

        // Discovery beacons.
        {
            let stop = stop.clone();
            let ann = Announcement {
                ember_link: protocol::PROTO_VERSION,
                id: protocol::random_hex(8)?,
                name: cfg.name.trim().to_string(),
                port,
                codec: codec_kind(&cfg.codec),
                width: cfg.width,
                height: cfg.height,
                fps: cfg.fps,
                encrypted: !cfg.pin.is_empty(),
                host: String::new(),
                computer: discovery::computer_name(),
            };
            threads.push(
                thread::Builder::new()
                    .name("link-beacon".into())
                    .spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            discovery::announce(&ann);
                            for _ in 0..10 {
                                if stop.load(Ordering::Relaxed) {
                                    return;
                                }
                                thread::sleep(Duration::from_millis(100));
                            }
                        }
                    })?,
            );
        }

        // Encoder. A frame carries the time it was offered (see [`LinkSender::push_frame`]) so the
        // receiver's latency covers the sender's queueing and encode wait too.
        let (frames_tx, frames_rx) = crossbeam_channel::bounded::<(VideoFrame, u64)>(1);
        let mut encoder_proc = None;
        let (external, mut external_rx) =
            if cfg.external_stream && matches!(cfg.codec, LinkCodec::Hardware { .. }) {
                let (t, r) = crossbeam_channel::bounded::<Vec<u8>>(256);
                (Some(t), Some(r))
            } else {
                (None, None)
            };
        match cfg.codec.clone() {
            LinkCodec::Jpeg { full_chroma, .. } => {
                let qstate = quality_state
                    .clone()
                    .expect("a JPEG link has quality state");
                // obs-teleport's design: several workers each encode a whole
                // frame, so throughput scales with cores while every frame
                // is one simple JPEG; an orderer sends them strictly in order.
                // Like obs-teleport (a goroutine per frame on every core): all cores but one.
                // The wait queue is small and newest-wins ([`JPEG_JOB_QUEUE`]): a burst is absorbed,
                // an encoder that is slower than the source sheds old pictures instead of parking
                // them (and `frames_skipped` shows it).
                let workers = ferrous_core::cpu::software_worker_count(16);
                let jobs: Arc<Mutex<std::collections::VecDeque<JpegJob>>> = Arc::default();
                // One token per submitted job. Bounded so an overloaded encoder cannot accumulate
                // them without limit; a worker that finds the queue empty just loops.
                let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(workers * 2);
                let (done_tx, done_rx) = crossbeam_channel::unbounded::<(u64, Vec<u8>, Video)>();
                // HUNT-RSS §13: one release channel per worker, so a token reaches *that* worker's
                // scratch (a shared queue could let one worker take two). Sent by the dispatcher on
                // the idle edge, never by a timer; a busy worker takes its token between jobs.
                let mut release_txs = Vec::with_capacity(workers);
                let mut release_rxs = Vec::with_capacity(workers);
                for _ in 0..workers {
                    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
                    release_txs.push(tx);
                    release_rxs.push(rx);
                }
                let (w, h) = (cfg.width, cfg.height);
                for i in 0..workers {
                    let release_rx = release_rxs.remove(0);
                    let (jobs, wake_rx, done_tx, wstats) = (
                        jobs.clone(),
                        wake_rx.clone(),
                        done_tx.clone(),
                        stats.clone(),
                    );
                    threads.push(thread::Builder::new().name(format!("link-jpeg-{i}")).spawn(move || {
                        // L17: encode work stays below normal, so a game/the receiver's own encoder
                        // keeps the cores. The receiver's decode workers mirror this only on request
                        // (see `receiver::WorkerPriority`): the pair has to measure that trade.
                        ferrous_core::cpu::background_thread_priority();
                        let mut enc = match codec::JpegEncoder::with_chroma(full_chroma) {
                            Ok(e) => e,
                            Err(e) => return log::error!("Ferrous Link: JPEG encoder: {e}"),
                        };
                        // This worker's contribution to the summed scratch gauge. Only this thread
                        // updates it, so a delta against the atomic is exact without a lock.
                        let mut reported_scratch = 0u64;
                        // Set when this worker released: the next encode's fresh allocations are the
                        // cost of the resume, reported as `encoder_scratch_reacquired`.
                        let mut reacquire_from: Option<u64> = None;
                        loop {
                            let mut got_job = false;
                            let mut got_release = false;
                            let mut disconnected = false;
                            crossbeam_channel::select! {
                                recv(wake_rx) -> msg => match msg {
                                    Ok(()) => got_job = true,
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
                                // HUNT-RSS §13: the dispatcher has had no picture for the idle
                                // threshold, so give the encode scratch back. This runs only
                                // between jobs, where the buffers belong to no encode. A picture
                                // already waiting means the scene was slow, not idle: keep the
                                // allocation instead of dropping it and re-acquiring at once.
                                if jobs.lock().is_empty() {
                                    let freed = enc.release_scratch();
                                    if freed > 0 {
                                        wstats.record_encoder_scratch_release(freed);
                                        wstats.note_encoder_scratch(&mut reported_scratch, 0);
                                        reacquire_from = Some(enc.fresh_scratch());
                                    }
                                }
                                continue;
                            }
                            if !got_job {
                                continue;
                            }
                            let Some(job) = jobs.lock().pop_front() else {
                                continue;
                            };
                            let (seq, ts, f, q) = (job.seq, job.ts, job.frame, job.quality);
                            // The GPU already made JPEG's YCbCr at this size (as OBS hands
                            // obs-teleport its I420): compress that, no BGRA involved. The plane
                            // length proves the size, so a scaled link whose canvas is larger
                            // still takes this path, and a 4:4:4 link takes it when the pass wrote
                            // full-resolution chroma. Otherwise (no GPU YCbCr at this size, or the
                            // wrong chroma layout) the picture is encoded from BGRA, which for a
                            // scaled link also means a CPU box filter — counted (L3).
                            let r = match jpeg_source(&f, w, h, full_chroma) {
                                JpegSource::GpuYuv(yuv) => {
                                    static ONCE: std::sync::Once = std::sync::Once::new();
                                    ONCE.call_once(|| log::info!("Ferrous Link: JPEG straight from the GPU's YCbCr (no BGRA read-back)"));
                                    wstats.frames_from_gpu_yuv.fetch_add(1, Ordering::Relaxed);
                                    if full_chroma {
                                        enc.encode_jfif_i444(w, h, yuv, q, ts)
                                    } else {
                                        enc.encode_jfif_nv12(w, h, yuv, q, ts)
                                    }
                                }
                                JpegSource::Empty => Err(anyhow::anyhow!("frame has no pixels")),
                                JpegSource::Bgra => {
                                    wstats.frames_from_bgra.fetch_add(1, Ordering::Relaxed);
                                    enc.encode(&codec::scale(&f, w, h), q, ts)
                                }
                            };
                            match r {
                                Ok(payload) => {
                                    let _ = done_tx.send((seq, protocol::frame(kind::VIDEO, &payload), Video::Independent));
                                }
                                // Keep the sequence intact: an empty entry is skipped.
                                Err(e) => {
                                    log::warn!("Ferrous Link: JPEG encode failed: {e}");
                                    let _ = done_tx.send((seq, Vec::new(), Video::Independent));
                                }
                            }
                            // Publish the scratch gauge (and, after a release, whether the resume had
                            // to allocate again).
                            wstats.note_encoder_scratch(&mut reported_scratch, enc.scratch_bytes() as u64);
                            if let Some(from) = reacquire_from.take() {
                                if enc.fresh_scratch() > from {
                                    wstats.encoder_scratch_reacquired.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    })?);
                }
                {
                    let (clients, stats) = (clients.clone(), stats.clone());
                    threads.push(thread::Builder::new().name("link-order".into()).spawn(
                        move || {
                            let mut orderer = SenderOrderer::new();
                            // HUNT-LOGGING #8: starts at "now", so the first stall of this thread
                            // logs and the rest wait for the window; `orderer_stalls` keeps every
                            // stall either way.
                            let mut next_stall_warn = Instant::now();
                            let send = |body: Vec<u8>, kind: Video| {
                                if body.is_empty() {
                                    return;
                                }
                                broadcast_video(&clients, &stats, body, kind);
                                stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                            };
                            loop {
                                match done_rx.recv_timeout(ORDERER_TICK) {
                                    Ok((seq, body, kind)) => {
                                        for (body, kind) in orderer.push(seq, body, kind) {
                                            send(body, kind);
                                        }
                                    }
                                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                        // L16: a sequence never answered would freeze every receiver
                                        // for ever. JPEG pictures are independent: skip it.
                                        let Some(waited) = orderer.stalled_for(Instant::now())
                                        else {
                                            continue;
                                        };
                                        let (skipped, count) = orderer.skip_ahead();
                                        stats.orderer_stalls.store(count, Ordering::Relaxed);
                                        // HUNT-LOGGING #8: the counter keeps every stall; the line
                                        // keeps the window. The message still carries the
                                        // cumulative stall count.
                                        if Instant::now() >= next_stall_warn {
                                            log::warn!(
                                                "Ferrous Link: the encode orderer waited {} ms \
                                                 for a missing picture (stall {}); skipped \
                                                 {skipped} sequence number(s) so the picture \
                                                 keeps moving",
                                                waited.as_millis(),
                                                count
                                            );
                                            next_stall_warn = Instant::now() + ORDERER_STALL_WARN;
                                        }
                                        for (body, kind) in orderer.drain() {
                                            send(body, kind);
                                        }
                                    }
                                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                        },
                    )?);
                }
                let stats = stats.clone();
                stats
                    .quality
                    .store(qstate.effective() as u32, Ordering::Relaxed);
                threads.push(thread::Builder::new().name("link-dispatch".into()).spawn(
                    move || {
                        let mut last: Option<Arc<Vec<u8>>> = None;
                        // The idle-release policy rides on this dispatcher's own wake-ups, and
                        // `release_txs` moves in here so the workers see the channel close when
                        // this thread ends (teardown).
                        let mut idle = ScratchIdle::new(Instant::now());
                        for (seq, (f, ts)) in frames_rx.into_iter().enumerate() {
                            let seq = seq as u64;
                            // L11/L14: read the live quality *per picture*, so a settings apply and
                            // the adaptive controller both take effect on the next frame instead of
                            // needing the sender restarted (and every receiver reconnected).
                            let q = qstate.effective();
                            // `ts` is when the engine offered the frame (push_frame), not when it
                            // reached this dispatcher: the receiver's `latency_ms` now includes the
                            // one-frame queue wait here. It still cannot measure from capture - a
                            // VideoFrame carries no capture timestamp (a `captured_us` field set by
                            // the compositor would be needed for that).
                            // Unchanged picture (a static scene): a tiny repeat
                            // instead of a new JPEG. A receiver that just joined
                            // needs a real picture first.
                            let joined = force_key.swap(false, Ordering::Relaxed);
                            // (A frame with only GPU-made YCbCr is identified by that buffer.)
                            let pixels = if f.data.is_empty() {
                                f.nv12.clone().unwrap_or_else(|| f.data.clone())
                            } else {
                                f.data.clone()
                            };
                            if !joined && last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &pixels)) {
                                let _ = done_tx.send((
                                    seq,
                                    protocol::frame(kind::REPEAT, &ts.to_be_bytes()),
                                    Video::Repeat,
                                ));
                                // HUNT-RSS §13: a repeat neither needs nor touches the encoder
                                // scratch, so this is the wake that measures "no picture has been
                                // encoded". On the idle edge, one token per worker (a bounded
                                // policy: cooldown plus a doubling threshold, see `ScratchIdle`).
                                if idle.poll(Instant::now()) {
                                    for tx in &release_txs {
                                        let _ = tx.try_send(());
                                    }
                                    stats.encoder_idle_releases.fetch_add(1, Ordering::Relaxed);
                                }
                            } else {
                                last = Some(pixels);
                                idle.job(Instant::now());
                                // Never blocks (the old `job_tx.send` parked the dispatcher while
                                // every worker was busy, which is what let the backlog age): the
                                // queue is bounded and the oldest picture is dropped instead.
                                let dropped = {
                                    let mut queue = jobs.lock();
                                    push_jpeg_job(
                                        &mut queue,
                                        JpegJob {
                                            seq,
                                            ts,
                                            frame: f,
                                            quality: q,
                                            must_send: joined,
                                        },
                                    )
                                };
                                if let Some(dropped) = dropped {
                                    // Answer the dropped sequence so `link-order` advances and the
                                    // pictures after it stay in order; an empty body is skipped.
                                    let _ =
                                        done_tx.send((dropped.seq, Vec::new(), Video::Independent));
                                    record_encode_shed(&stats);
                                }
                                // If this fails the channel is full, i.e. there are already more
                                // pending tokens than queued jobs, so a worker will take this one.
                                let _ = wake_tx.try_send(());
                            }
                        }
                    },
                )?);
            }
            LinkCodec::Lossless => {
                let (clients, stats, force_key) = (clients.clone(), stats.clone(), force_key);
                let (w, h) = (cfg.width, cfg.height);
                threads.push(thread::Builder::new().name("link-encode".into()).spawn(
                    move || {
                        ferrous_core::cpu::background_thread_priority();
                        let mut enc = LosslessEncoder::default();
                        let mut last: Option<Arc<Vec<u8>>> = None;
                        // This thread is the only owner of the chunk scratch, so the release runs
                        // inline here (no per-worker channel): still on the idle edge, still
                        // between frames.
                        let mut idle = ScratchIdle::new(Instant::now());
                        let mut reported_scratch = 0u64;
                        let mut reacquire_from: Option<u64> = None;
                        // `ts` is the ingest stamp from push_frame (not this encode moment), so the
                        // receiver's `latency_ms` includes the wait for this encoder.
                        for (f, ts) in frames_rx {
                            let unchanged = last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &f.data));
                            if unchanged && !force_key.load(Ordering::Relaxed) {
                                // Unchanged picture: a repeat (which never displaces a
                                // pending delta, so the chain stays intact).
                                broadcast_video(
                                    &clients,
                                    &stats,
                                    protocol::frame(kind::REPEAT, &ts.to_be_bytes()),
                                    Video::Repeat,
                                );
                                stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                                // HUNT-RSS §13: no picture has been encoded for the idle threshold.
                                // Dropping `prev` makes the next encode a key by construction, which
                                // is what the receiver's gate asks for after a pause anyway.
                                if idle.poll(Instant::now()) {
                                    let (buffers, bytes) = enc.release_scratch();
                                    stats.record_lossless_scratch_release(buffers, bytes);
                                    stats.note_encoder_scratch(
                                        &mut reported_scratch,
                                        enc.scratch_bytes() as u64,
                                    );
                                    if buffers > 0 {
                                        reacquire_from = Some(enc.fresh_scratch());
                                    }
                                    stats.encoder_idle_releases.fetch_add(1, Ordering::Relaxed);
                                }
                                continue;
                            }
                            last = Some(f.data.clone());
                            idle.job(Instant::now());
                            let f = codec::scale(&f, w, h);
                            let want = force_key.swap(false, Ordering::Relaxed);
                            let (payload, key) = enc.encode(&f, ts, want);
                            let body = protocol::frame(kind::VIDEO, &payload);
                            if broadcast_video(
                                &clients,
                                &stats,
                                body,
                                if key { Video::Key } else { Video::Delta },
                            ) {
                                force_key.store(true, Ordering::Relaxed);
                            }
                            stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                            stats.note_encoder_scratch(
                                &mut reported_scratch,
                                enc.scratch_bytes() as u64,
                            );
                            if let Some(from) = reacquire_from.take() {
                                if enc.fresh_scratch() > from {
                                    stats
                                        .encoder_scratch_reacquired
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    },
                )?);
            }
            LinkCodec::Hardware {
                encoder,
                bitrate_kbps,
                preset,
            } => {
                let fps = cfg.fps.max(1);
                let es = EncoderSettings {
                    encoder: encoder.clone(),
                    // VBR: a CBR buffer starves keyframes and fine detail.
                    rate_control: RateControl::Vbr,
                    bitrate_kbps,
                    quality: 23,
                    preset: if encoder.contains("nvenc") {
                        format!("p{}", preset.clamp(1, 7))
                    } else {
                        String::new()
                    },
                    keyframe_interval_secs: 1,
                    b_frames: 0,
                    custom_args: String::new(),
                    effort: ferrous_core::EncoderEffort::Auto,
                };
                // Ferrous Studio converts (and scales) to NV12 on all cores, so the pipe
                // carries 1.5 bytes per pixel instead of 4 and FFmpeg's
                // single-threaded converter is skipped; hardware encoders
                // take NV12 as it is.
                let mut stdout: Box<dyn Read + Send> = if let Some(rx) = external_rx.take() {
                    let _ = (&es, &frames_rx);
                    Box::new(ChanReader {
                        rx,
                        buf: Vec::new(),
                        pos: 0,
                        stop: stop.clone(),
                    })
                } else {
                    let (w, h) = ((cfg.width & !1).max(2), (cfg.height & !1).max(2));
                    let mut args: Vec<String> = [
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "nv12",
                    ]
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
                    args.extend([
                        "-s".into(),
                        format!("{w}x{h}"),
                        "-r".into(),
                        fps.to_string(),
                        "-i".into(),
                        "pipe:0".into(),
                    ]);
                    let want = ferrous_encode::args::encoder_pix_fmt(&encoder);
                    if want != "nv12" {
                        args.extend(["-vf".into(), format!("format={want}")]);
                    }
                    // The Link sender applies its own low-latency tuning below; don't add the
                    // output path's live args on top of it.
                    args.extend(ferrous_encode::args::video_args(&es, fps, false));
                    // Low-latency tuning per encoder family (later options win).
                    if encoder == "libx264" || encoder == "libx265" {
                        args.extend(["-tune".into(), "zerolatency".into()]);
                    } else if encoder.ends_with("_nvenc") {
                        // The recording settings above add a 20-frame lookahead, which holds frames back and
                        // releases them in bursts (stutter on the receiver); `-delay 0` makes NVENC hand each
                        // frame out as soon as it is encoded. "hq" with no B-frames or lookahead keeps the latency
                        // low and looks clearly better than the "ll" tune at the same bitrate.
                        args.extend(
                            [
                                "-tune",
                                "hq",
                                "-zerolatency",
                                "1",
                                "-delay",
                                "0",
                                "-rc-lookahead",
                                "0",
                                "-temporal-aq",
                                "0",
                                "-bf",
                                "0",
                            ]
                            .iter()
                            .map(|s| s.to_string()),
                        );
                    } else if encoder.ends_with("_qsv") || encoder.ends_with("_amf") {
                        args.extend(["-bf", "0"].iter().map(|s| s.to_string()));
                    }
                    args.extend(
                        [
                            "-f",
                            "mpegts",
                            "-flush_packets",
                            "1",
                            "-muxdelay",
                            "0",
                            "pipe:1",
                        ]
                        .iter()
                        .map(|s| s.to_string()),
                    );
                    let mut child = ferrous_encode::ffmpeg::command(&cfg.ffmpeg)
                        .args(&args)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|e| {
                            anyhow::anyhow!("couldn't start FFmpeg for Ferrous Link: {e}")
                        })?;
                    let mut stdin = child.stdin.take().unwrap();
                    let stdout = child.stdout.take().unwrap();
                    let child = Arc::new(Mutex::new(child));
                    encoder_proc = Some(child);
                    let stats2 = stats.clone();
                    threads.push(thread::Builder::new().name("link-encode".into()).spawn(
                        move || {
                            ferrous_core::cpu::background_thread_priority();
                            // Zero-copy was not chosen for this Hardware Link. The decision is the
                            // engine's (zero-copy encoding off, a CPU renderer, a non-Program
                            // target, a Link fps different from the canvas, an encoder other than
                            // NVENC H.264/HEVC, or the in-process encoder failing to start), and
                            // every one of those looks the same from here. Say it once on the first
                            // frame: otherwise the only visible sign was a permanently busy
                            // encoder, and the Link panel showed nothing.
                            let mut said_fallback = false;
                            let mut conv: Option<ferrous_output::convert::Converter> = None;
                            let mut nv12 = Vec::new();
                            let mut last: Option<Arc<Vec<u8>>> = None;
                            let mut last_write: Option<Instant> = None;
                            for (f, _ts) in frames_rx {
                                if !said_fallback {
                                    said_fallback = true;
                                    log::warn!(
                                        "Ferrous Link: this Hardware link is encoded by FFmpeg, not \
                                         by the in-process zero-copy GPU encoder (the engine chose \
                                         the FFmpeg path; zero-copy needs NVENC H.264/HEVC on the \
                                         Program picture at the canvas frame rate). This PC \
                                         re-encodes the Link's pictures instead of using the \
                                         shared GPU encoder."
                                    );
                                }
                                // The GPU compositor may have converted it already.
                                let ready = f.nv12.as_ref().filter(|n| {
                                    !f.nv12_jfif
                                        && (f.width, f.height) == (w, h)
                                        && n.len() == ferrous_output::convert::frame_bytes(w, h)
                                });
                                // A frame with only GPU-made YCbCr is identified by that buffer.
                                let pixels = if f.data.is_empty() {
                                    f.nv12.clone().unwrap_or_else(|| f.data.clone())
                                } else {
                                    f.data.clone()
                                };
                                // A still picture must not be re-encoded: FFmpeg runs at the rate
                                // of the frames fed to it, so writing the same pixels 60 times a
                                // second burned a whole hardware (or x264) encode for an image
                                // that never changes, while the receiver only holds the last
                                // decoded picture anyway. Feed one refresh per second - the same
                                // cadence as the JPEG/Lossless REPEAT and the in-process encoder's
                                // 1 s keyframe - so the stream never goes silent and a decoder that
                                // joined at a keyframe keeps getting pictures. `nv12`/`f.nv12` must
                                // already hold the picture; `last_write` is `None` until the first
                                // write.
                                let unchanged =
                                    last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &pixels));
                                if unchanged
                                    && (ready.is_some() || !nv12.is_empty())
                                    && last_write.is_some_and(|t| t.elapsed() < STATIC_REFRESH)
                                {
                                    stats2.frames_static_skipped.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                if let Some(ready) = ready {
                                    if stdin.write_all(ready).is_err() {
                                        break;
                                    }
                                    last = Some(pixels);
                                    last_write = Some(Instant::now());
                                    nv12.clear();
                                    stats2.frames_sent.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                // An unchanged frame at the refresh still needn't be converted.
                                if !unchanged || nv12.is_empty() {
                                    if conv.as_ref().is_none_or(|c| {
                                        c.output_size() != (w, h)
                                            || c.input_size() != (f.width, f.height)
                                    }) {
                                        conv = Some(ferrous_output::convert::Converter::new(
                                            (f.width, f.height),
                                            (w, h),
                                            ferrous_output::convert::YuvLayout::Nv12,
                                        ));
                                    }
                                    conv.as_ref().unwrap().convert(&f.data, &mut nv12);
                                    last = Some(pixels);
                                }
                                if stdin.write_all(&nv12).is_err() {
                                    break;
                                }
                                last_write = Some(Instant::now());
                                stats2.frames_sent.fetch_add(1, Ordering::Relaxed);
                            }
                        },
                    )?);
                    Box::new(stdout)
                };
                let (clients, stats) = (clients.clone(), stats.clone());
                let budget = queue_budget.clone();
                threads.push(thread::Builder::new().name("link-stream".into()).spawn(
                    move || {
                        let mut buf = vec![0u8; 64 * 1024];
                        let mut scan = crate::ts::Scanner::default();
                        // The join a mid-GOP receiver is served ([`JOIN_DVR`]): PAT + PMT +
                        // every packet since the newest keyframe. Reset at each keyframe, grown
                        // by each chunk after it, so it always ends with the newest bytes — a
                        // joiner's next chunk continues without a gap or a duplicate.
                        let mut dvr: Vec<u8> = Vec::new();
                        loop {
                            match stdout.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    let packets = scan.feed(&buf[..n]);
                                    if packets.is_empty() {
                                        continue;
                                    }
                                    // Where a keyframe starts in this chunk, the DVR resets to
                                    // it: tables first, then from there.
                                    if let Some(at) = packets
                                        .iter()
                                        .position(|p| p.1 == crate::ts::Packet::Keyframe)
                                    {
                                        if let (Some(pat), Some(pmt)) = (scan.pat, scan.pmt) {
                                            dvr.clear();
                                            dvr.extend_from_slice(&pat);
                                            dvr.extend_from_slice(&pmt);
                                            for p in &packets[at..] {
                                                dvr.extend_from_slice(&p.0);
                                            }
                                        }
                                    } else if !dvr.is_empty() {
                                        for p in &packets {
                                            dvr.extend_from_slice(&p.0);
                                        }
                                        if dvr.len() > JOIN_DVR_MAX {
                                            dvr.clear();
                                        }
                                    }
                                    let mut all =
                                        Vec::with_capacity(packets.len() * crate::ts::PACKET + 8);
                                    // A chunk from FFmpeg cannot be attributed to the frame that
                                    // produced it (the muxer splits/reorders packets), so it is
                                    // stamped when the bytes leave the pipe. The in-process
                                    // encoder's packets do carry a `pts`; a per-packet capture stamp
                                    // would be needed to measure latency from capture here.
                                    all.extend_from_slice(&protocol::now_us().to_be_bytes());
                                    for p in &packets {
                                        all.extend_from_slice(&p.0);
                                    }
                                    broadcast_stream(
                                        &clients,
                                        &stats,
                                        budget.load(Ordering::Relaxed),
                                        all,
                                        if dvr.is_empty() { None } else { Some(&dvr) },
                                    );
                                }
                            }
                        }
                    },
                )?);
            }
        }

        // Bandwidth meter: the sender's rate, its **bandwidth estimate**, and the adaptive quality
        // controller (AUDIT-LINK-FULL L11). One thread, one 1 Hz tick; nothing here is on the send
        // path.
        {
            let (stats, stop, queue_clients) = (stats.clone(), stop.clone(), clients.clone());
            let budget = queue_budget.clone();
            let qstate = quality_state.clone();
            threads.push(thread::spawn(move || {
                // Mirrors the receiver's opt-in perf line. `frames_static_skipped` is the number
                // that shows the FFmpeg Hardware path is now skipping a still picture.
                let perf_log =
                    std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
                let mut last_line = Instant::now();
                let mut last = 0u64;
                let mut last_wire = 0u64;
                let mut estimate = SocketEstimate::new();
                while !stop.load(Ordering::Relaxed) {
                    // C14: wake every 100 ms so a stop joins this thread in ~100 ms instead of up to a
                    // full second. The sample cadence is still 1 Hz.
                    for _ in 0..10 {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    // C2: the send-queue gauge shares this tick (it is already a 1 Hz sample).
                    sample_queues(&queue_clients, &stats);
                    let clients = stats.clients.load(Ordering::Relaxed).max(1) as f64;
                    let sent = stats.bytes_sent.load(Ordering::Relaxed);
                    let wire = stats.wire_bytes.load(Ordering::Relaxed);
                    stats
                        .kbps
                        .store(((sent - last) * 8 / 1000) as u32, Ordering::Relaxed);
                    stats
                        .wire_kbps
                        .store(((wire - last_wire) * 8 / 1000) as u32, Ordering::Relaxed);
                    let blocked_ms = stats.max_write_us.swap(0, Ordering::Relaxed) / 1000;
                    stats
                        .write_stall_ms
                        .store(blocked_ms.min(u32::MAX as u64) as u32, Ordering::Relaxed);
                    let sample = SocketSample {
                        // Per client: two receivers cost two writes of the same picture, and the
                        // estimate is about the path, not the fan-out.
                        delivered_bps: (wire - last_wire) as f64 / clients,
                        offered_bps: (sent - last) as f64 / clients,
                        blocked_ms,
                        // The ordered queue only. `staged_bytes` is published for the UI/soak but
                        // deliberately kept out here: see `SenderStats::ordered_queue_frac`.
                        queue_frac: stats.ordered_queue_frac(budget.load(Ordering::Relaxed)),
                        video_saturated: stats.clients.load(Ordering::Relaxed) > 0
                            && stats.queue_frames.load(Ordering::Relaxed)
                                >= stats
                                    .clients
                                    .load(Ordering::Relaxed)
                                    .saturating_mul(VIDEO_QUEUE as u32),
                    };
                    last = sent;
                    last_wire = wire;
                    estimate.record(&sample);
                    stats.estimate_kbps.store(
                        (estimate.delivered_bps() * 8.0 / 1000.0) as u32,
                        Ordering::Relaxed,
                    );
                    // A link with nobody watching offers nothing: no evidence for the controller to
                    // act on, so leave the picture quality alone until a receiver is back.
                    if let Some(q) = &qstate {
                        if stats.clients.load(Ordering::Relaxed) > 0
                            && (sample.offered_bps > 0.0 || sample.delivered_bps > 0.0)
                        {
                            q.tick(estimate.classify(&sample));
                            stats.quality.store(q.effective() as u32, Ordering::Relaxed);
                            stats
                                .quality_floor
                                .store(q.floor() as u32, Ordering::Relaxed);
                            stats
                                .quality_down_steps
                                .store(q.down_steps(), Ordering::Relaxed);
                            stats
                                .quality_up_steps
                                .store(q.up_steps(), Ordering::Relaxed);
                        }
                    }
                    if perf_log
                        && stats.clients.load(Ordering::Relaxed) > 0
                        && last_line.elapsed() >= Duration::from_secs(5)
                    {
                        last_line = Instant::now();
                        log::info!("perf: link sender {perf_name}: {}", stats.stats_line());
                    }
                }
            }));
        }

        Ok(Self {
            port,
            wake_addr,
            stats,
            queue_budget,
            frames: frames_tx,
            clients,
            stop,
            threads,
            encoder_proc,
            external,
            config: Mutex::new(cfg),
            quality: quality_state,
            audio,
        })
    }

    /// Where the in-process encoder's MPEG-TS goes ([`SenderConfig::external_stream`]).
    pub fn stream_input(&self) -> Option<Sender<Vec<u8>>> {
        self.external.clone()
    }

    /// Whether anyone is connected (an in-process encoder can skip work while nobody watches).
    pub fn has_clients(&self) -> bool {
        self.stats.clients.load(Ordering::Relaxed) > 0
    }

    /// The config this sender is running with. A settings apply diffs the new value against this.
    pub fn config(&self) -> SenderConfig {
        self.config.lock().clone()
    }

    /// Whether audio is currently sent (hot-applied; the engine can use it to decide whether its
    /// mixer subscription is still needed).
    pub fn audio_enabled(&self) -> bool {
        self.audio.load(Ordering::Relaxed)
    }

    /// Applies a new settings value to the **running** sender (AUDIT-LINK-FULL L14).
    ///
    /// Quality and audio on/off are hot-applied: the JPEG dispatcher reads the quality per picture
    /// and [`LinkSender::push_audio`] checks the audio gate per chunk, so every receiver stays
    /// connected. A receiver needs no wire field to decode the new quality — a JPEG carries its own
    /// quantisation tables, so `PROTO_VERSION` does not move.
    ///
    /// Every session fact — codec/chroma/bitrate/preset, wire size, frame rate, port, PIN, name,
    /// encoder source — is named in [`ApplyReport::rebuild`] with the reason; nothing is half-applied
    /// when one of those changed. The caller keeps the sender when `needs_rebuild()` is false and
    /// replaces it when it is true (the engine's `sync_links` is the call site).
    pub fn apply(&self, next: &SenderConfig) -> ApplyReport {
        let mut cfg = self.config.lock();
        let report = diff_config(&cfg, next);
        if report.needs_rebuild() {
            // No partial apply: the restart the caller is about to do carries every change.
            report.log(&cfg.name);
            return report;
        }
        if report.hot.contains(&ApplyField::Audio) {
            self.audio.store(next.audio, Ordering::Relaxed);
            // Audio is part of the ordered queue's budget, so it moves with the flag.
            let budget = queue_budget(next);
            self.queue_budget.store(budget, Ordering::Relaxed);
            self.stats
                .queue_budget_bytes
                .store(budget, Ordering::Relaxed);
        }
        if report.hot.contains(&ApplyField::Quality) {
            if let (LinkCodec::Jpeg { quality, .. }, Some(q)) = (&next.codec, &self.quality) {
                // The user's new setting wins immediately; the controller rebuilds its band around it
                // and backs off again only if the socket is still congested.
                q.set_target(*quality);
            }
        }
        self.publish_quality();
        report.log(&cfg.name);
        *cfg = next.clone();
        report
    }

    /// Publishes the quality band and its transition counters (stats readers only; cheap).
    fn publish_quality(&self) {
        if let Some(q) = &self.quality {
            self.stats
                .quality
                .store(q.effective() as u32, Ordering::Relaxed);
            self.stats
                .quality_target
                .store(q.target() as u32, Ordering::Relaxed);
            self.stats
                .quality_floor
                .store(q.floor() as u32, Ordering::Relaxed);
            self.stats
                .quality_down_steps
                .store(q.down_steps(), Ordering::Relaxed);
            self.stats
                .quality_up_steps
                .store(q.up_steps(), Ordering::Relaxed);
        }
    }

    /// Offers a frame; skipped if the encoder is still busy with the last one.
    ///
    /// The frame is stamped here, when the engine hands it over, so on the JPEG/Lossless paths the
    /// receiver's `latency_ms` covers this sender's queueing and encode wait as well. It still
    /// cannot measure from capture: [`VideoFrame`] carries no capture timestamp. A `captured_us`
    /// field set by the compositor and carried through the frame channel would be needed for that.
    /// (The Hardware paths stamp their compressed chunks when they leave the encoder; see the
    /// FFmpeg stream thread.)
    pub fn push_frame(&self, frame: &VideoFrame) {
        // Fed straight from the GPU encoder instead.
        if self.external.is_some() {
            return;
        }
        // Nobody watching: don't spend CPU encoding, hardware or not. (The
        // hardware encoder just waits on its pipe, and a receiver that joins
        // starts on the next keyframe, at most a second later.)
        if self.stats.clients.load(Ordering::Relaxed) == 0 {
            return;
        }
        if let Err(TrySendError::Full(_)) =
            self.frames.try_send((frame.clone(), protocol::now_us()))
        {
            record_ingest_skip(&self.stats);
        }
    }

    /// Interleaved 48 kHz stereo f32, sent as 16-bit PCM.
    pub fn push_audio(&self, samples: &[f32]) {
        // Hot-applied (L14): turning audio off stops the chunks here, without a restart. The engine's
        // feed thread may keep calling; this is the one gate that matters.
        if !self.audio.load(Ordering::Relaxed) {
            return;
        }
        if self.stats.clients.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut payload = protocol::now_us().to_be_bytes().to_vec();
        payload.reserve(samples.len() * 2);
        for s in samples {
            payload.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        broadcast(
            &self.clients,
            &self.stats,
            self.queue_budget.load(Ordering::Relaxed),
            protocol::frame(kind::AUDIO, &payload),
        );
    }
}

impl Drop for LinkSender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // C14: the accept thread is blocked in `accept()`, so waking it is the stop signal: one
        // loopback connection makes accept return immediately, the stop check discards it and the
        // thread leaves. Bounded so a wedged socket cannot hold the drop.
        let _ = TcpStream::connect_timeout(&self.wake_addr, Duration::from_millis(100));
        // Let go of the in-process encoder's channel, so it sees the Link is gone once the reader ends.
        self.external = None;
        for c in self.clients.lock().drain(..) {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        // Closing the frame channel ends the encoder thread.
        let (dead_tx, _) = crossbeam_channel::bounded(1);
        self.frames = dead_tx;
        if let Some(p) = &self.encoder_proc {
            let _ = p.lock().kill();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        let mut r = released().lock();
        r.retain(|(_, t)| t.elapsed() < Duration::from_secs(10));
        r.push((self.port, Instant::now()));
    }
}

/// Handshakes allowed at once; further connections are dropped until one finishes.
const MAX_PENDING_HANDSHAKES: usize = 8;

/// Most receivers one Link serves at once. Each accepted client costs two threads, a 256 KB
/// `BufWriter`, 4 MB socket buffers and a share of the ordered-queue budget, and the encode is
/// shared by all of them. A handful covers a second PC, a preview and a spare; anything beyond is
/// refused (and logged) instead of letting an unattended Link accumulate threads and memory.
const MAX_CLIENTS: usize = 4;

/// Sends the Hello, runs the PAKE when a PIN is set, and verifies both confirmations. Fails after
/// 5 s of silence.
fn handshake(
    mut stream: TcpStream,
    hello: &Hello,
    pin: &str,
) -> anyhow::Result<(TcpStream, Cipher, Cipher)> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let hello_bytes = serde_json::to_vec(hello)?;
    protocol::write_raw(&mut stream, &hello_bytes)?;
    if pin.is_empty() {
        // Open link: the receiver's plaintext AUTH is the only handshake message.
        let mut rx = Cipher::new(None, 2);
        let auth = rx.open(protocol::read_raw_limited(
            &mut stream,
            protocol::MAX_HANDSHAKE,
        )?)?;
        if auth.first() != Some(&kind::AUTH) {
            anyhow::bail!("bad handshake");
        }
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        return Ok((stream, rx, Cipher::new(None, 1)));
    }

    // SPAKE2: the sender is party A. The Hello bytes are the associated data.
    let (pa, state) = crate::pake::start_sender(pin, &hello_bytes)?;
    protocol::write_raw(&mut stream, &pa)?;
    let pb = protocol::read_raw_limited(&mut stream, protocol::MAX_HANDSHAKE)?;
    let out = crate::pake::finish_sender(state, &pb)?;
    protocol::write_raw(&mut stream, &out.confirmation)?;
    let peer = protocol::read_raw_limited(&mut stream, protocol::MAX_HANDSHAKE)?;
    out.verify_peer(&peer)?;

    let (k_s2r, k_r2s) = protocol::record_keys(&out.session_key);
    let tx = Cipher::new(Some(k_s2r), 1);
    let rx = Cipher::new(Some(k_r2s), 2);
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok((stream, rx, tx))
}

fn add_client(
    clients: &Clients,
    stream: TcpStream,
    mut rx_cipher: Cipher,
    mut tx_cipher: Cipher,
    stats: Arc<SenderStats>,
    addr: SocketAddr,
    force_key: Arc<AtomicBool>,
) -> bool {
    protocol::tune_socket(&stream);
    // What the kernel actually gave this connection (AUDIT-LINK-FULL L1): the app-level queue is not
    // the whole backlog, so publish the capacity the UI/soak has to add to it. A new client may have
    // negotiated a different window than the last one, so this is a plain store, not a max.
    {
        let (send, recv) = protocol::socket_buffers(&stream);
        if send > 0 && recv > 0 {
            stats.kernel_sndbuf_bytes.store(send, Ordering::Relaxed);
            stats.kernel_rcvbuf_bytes.store(recv, Ordering::Relaxed);
            log::debug!(
                "Ferrous Link: {addr} kernel buffers {send} B send / {recv} B receive (autotuned)"
            );
        }
    }
    let (tx, rx) = crossbeam_channel::unbounded::<Arc<Vec<u8>>>();
    let (wake, woken) = crossbeam_channel::bounded::<()>(1);
    let queued = Arc::new(AtomicU64::new(0));
    let video: Arc<Mutex<std::collections::VecDeque<Arc<Vec<u8>>>>> = Arc::default();
    let alive = Arc::new(AtomicBool::new(true));
    let Ok(writer) = stream.try_clone() else {
        log::warn!("Ferrous Link: receiver {addr} dropped: its socket could not be cloned");
        return false;
    };
    let Ok(reader) = stream.try_clone() else {
        log::warn!("Ferrous Link: receiver {addr} dropped: its socket could not be cloned");
        return false;
    };
    {
        let (queued, video, wake_self, alive) =
            (queued.clone(), video.clone(), wake.clone(), alive.clone());
        let wstats = stats.clone();
        thread::Builder::new()
            .name("link-send".into())
            .spawn(move || {
                let mut w = protocol::MessageWriter::new(writer);
                // This client's share of `staged_bytes`, as the gauge currently holds it (see
                // `account_staged`).
                let mut staged_in_gauge = 0usize;
                loop {
                    // Ordered messages (audio, stream, pongs) go first; then
                    // the newest video frame, if one is waiting.
                    let body = crossbeam_channel::select! {
                        recv(rx) -> m => match m {
                            Ok(b) => {
                                queued.fetch_sub(b.len() as u64, Ordering::Relaxed);
                                b
                            }
                            Err(_) => break,
                        },
                        recv(woken) -> m => match m {
                            Ok(()) => {
                                let next = video.lock().pop_front();
                                match next {
                                    Some(b) => {
                                        // More waiting: come back for it after this one.
                                        if !video.lock().is_empty() {
                                            let _ = wake_self.try_send(());
                                        }
                                        b
                                    }
                                    None => continue,
                                }
                            }
                            Err(_) => break,
                        },
                    };
                    // L11: the socket's own accounting. `wire_bytes` counts records the record layer
                    // accepted, and a write that takes noticeably longer than a frame's worth of
                    // bytes is the congestion signal the quality controller reads. The record layer
                    // batches, so `staged` is what it has not put on the socket yet (audio waiting
                    // for the next picture, normally); publishing it keeps the gauge honest about the
                    // record that has already left the ordered queue.
                    let started = Instant::now();
                    if w.send(&mut tx_cipher, &body).is_err() {
                        break;
                    }
                    let wrote_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
                    wstats.max_write_us.fetch_max(wrote_us, Ordering::Relaxed);
                    let staged = w.staged_len();
                    account_staged(&wstats, staged_in_gauge, staged);
                    staged_in_gauge = staged;
                    wstats
                        .wire_bytes
                        .fetch_add(body.len() as u64 + 4, Ordering::Relaxed);
                }
                alive.store(false, Ordering::Relaxed);
                // This client's staged bytes (if any) are no longer waiting for anything.
                account_staged(&wstats, staged_in_gauge, 0);
                let _ = w.into_inner().shutdown(Shutdown::Both);
            })
            .ok();
    }
    // Reader: answers pings so the receiver can measure latency, and is the client's liveness check.
    // The receiver pings once a second; five silent seconds means the peer is gone (Wi-Fi drop, PC
    // sleep), and without this the sender kept the client - so `has_clients()` stayed true and the
    // engine kept composing and encoding for a ghost.
    let (pong_tx, pong_queued) = (tx.clone(), queued.clone());
    let _ = reader.set_read_timeout(Some(Duration::from_millis(200)));
    let stop = Arc::new(AtomicBool::new(false));
    let reader_stop = stop;
    let reader_alive = alive.clone();
    let (reader_clients, reader_stats) = (clients.clone(), stats.clone());
    thread::spawn(move || {
        let mut r = BufReader::new(reader);
        let mut last_rx = Instant::now();
        loop {
            let Ok(raw) = protocol::read_raw_interruptible(
                &mut r,
                protocol::MAX_MESSAGE,
                &reader_stop,
                Some(last_rx + Duration::from_secs(5)),
            ) else {
                // Shut the socket: the writer's next send fails, which prunes the client.
                let _ = r.get_ref().shutdown(Shutdown::Both);
                break;
            };
            last_rx = Instant::now();
            let Ok(body) = rx_cipher.open(raw) else { break };
            if body.first() == Some(&kind::WANT_KEY) {
                // C5(b): the receiver idled and its delta chain is broken, so its next picture must
                // start a new one. One keyframe serves every client (the encoder's next picture),
                // the same lever a joining receiver pulls — a peer that does not know this kind
                // simply never sends it, and one that sends it to an old build is ignored there.
                force_key.store(true, Ordering::Relaxed);
                // An encoded stream has its newest keyframe at hand (see `broadcast_stream`).
                for c in reader_clients.lock().iter_mut() {
                    if Arc::ptr_eq(&c.alive, &reader_alive) {
                        c.stream_wait = true;
                    }
                }
                log::debug!("Ferrous Link: {addr} asked for a keyframe after idling");
                continue;
            }
            if body.first() == Some(&kind::PING) && body.len() >= 9 {
                let mut p = body[1..9].to_vec();
                p.extend_from_slice(&protocol::now_us().to_be_bytes());
                let msg = Arc::new(protocol::frame(kind::PONG, &p));
                pong_queued.fetch_add(msg.len() as u64, Ordering::Relaxed);
                if pong_tx.send(msg).is_err() {
                    break;
                }
            }
        }
        reader_alive.store(false, Ordering::Relaxed);
        // Remove this client now instead of waiting for the next frame/audio broadcast to notice
        // the failed socket: otherwise a ghost keeps `has_clients()` true (and the engine composing
        // for nobody) and counts against [`MAX_CLIENTS`].
        let mut cs = reader_clients.lock();
        cs.retain(|c| c.alive.load(Ordering::Relaxed));
        reader_stats
            .clients
            .store(cs.len() as u32, Ordering::Relaxed);
    });
    let mut cs = clients.lock();
    // Forget clients whose threads have already exited, then check the cap under the same lock:
    // two handshakes finishing together cannot both take the last slot.
    cs.retain(|c| c.alive.load(Ordering::Relaxed));
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
    if !alive.load(Ordering::Relaxed) {
        drop(cs);
        log::warn!("Ferrous Link: receiver {addr} dropped before it was added");
        let _ = stream.shutdown(Shutdown::Both);
        return false;
    }
    if cs.len() >= MAX_CLIENTS {
        let n = cs.len();
        drop(cs);
        log::warn!(
            "Ferrous Link: refusing receiver {addr}: {n} receivers are already connected (limit \
             {MAX_CLIENTS}); close one to make room"
        );
        let _ = stream.shutdown(Shutdown::Both);
        return false;
    }
    cs.push(Client {
        tx,
        queued,
        video,
        wake,
        alive,
        needs_key: true,
        stream_wait: true,
        stream,
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Client` over a real loopback socket pair, with its writer/reader threads not started: the
    /// test drives the depths exactly as an enqueue and a slow-then-caught-up writer would.
    #[allow(clippy::type_complexity)]
    fn test_client() -> (
        Client,
        crossbeam_channel::Receiver<Arc<Vec<u8>>>,
        crossbeam_channel::Receiver<()>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let stream = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let _peer = listener.accept().expect("accept").0;
        let (tx, rx) = crossbeam_channel::unbounded::<Arc<Vec<u8>>>();
        let (wake, woken) = crossbeam_channel::bounded::<()>(1);
        (
            Client {
                tx,
                queued: Arc::new(AtomicU64::new(0)),
                video: Arc::default(),
                wake,
                alive: Arc::new(AtomicBool::new(true)),
                needs_key: false,
                stream_wait: false,
                stream,
            },
            rx,
            woken,
        )
    }

    /// A receiver that falls behind on a lossless link loses pictures, never the truth of one: what
    /// waits for it is always a run of deltas on top of what it has, or starts with a keyframe.
    #[test]
    fn a_receiver_that_falls_behind_is_never_sent_a_delta_on_the_wrong_picture() {
        let (mut client, _rx, _woken) = test_client();
        client.needs_key = true;
        let waiting = client.video.clone();
        let clients: Clients = Arc::new(Mutex::new(vec![client]));
        let stats = SenderStats::default();
        // A picture is its number; what the receiver has is the last one it took.
        let (mut has, mut want_key, mut shown) = (None, true, 0);
        for n in 0u8..200 {
            // Every so often it takes a while for anything to leave.
            if n % 16 < 9 {
                while let Some(m) = waiting.lock().pop_front() {
                    let (key, n) = (m[0] == 1, m[1]);
                    assert!(key || has == Some(n - 1), "delta {n} on top of {has:?}");
                    has = Some(n);
                    shown += 1;
                }
            }
            let kind = if want_key { Video::Key } else { Video::Delta };
            let body = vec![u8::from(want_key), n];
            want_key = broadcast_video(&clients, &stats, body, kind);
        }
        assert!(shown > 80, "{shown} pictures got through");
        assert!(stats.frames_dropped.load(Ordering::Relaxed) > 0);
    }

    /// "The same as before" is no answer to a receiver that never had what came before.
    #[test]
    fn a_new_receiver_gets_a_picture_before_it_is_told_nothing_changed() {
        let (mut client, _rx, _woken) = test_client();
        client.needs_key = true;
        let waiting = client.video.clone();
        let clients: Clients = Arc::new(Mutex::new(vec![client]));
        let stats = SenderStats::default();
        assert!(broadcast_video(&clients, &stats, vec![0], Video::Repeat));
        assert!(waiting.lock().is_empty());
        broadcast_video(&clients, &stats, vec![1], Video::Independent);
        waiting.lock().clear();
        assert!(!broadcast_video(&clients, &stats, vec![2], Video::Repeat));
        assert_eq!(waiting.lock().len(), 1);
    }

    /// The published codec facts and queue budget: the dock can name the codec and compare the live
    /// gauge against the budget the sender really enforces, without re-deriving either.
    #[test]
    fn publishes_the_codec_facts_and_the_queue_budget() {
        let mut cfg = SenderConfig {
            name: "Facts".into(),
            codec: LinkCodec::Jpeg {
                quality: 85,
                full_chroma: true,
            },
            width: 1280,
            height: 720,
            fps: 60,
            port: 0,
            pin: String::new(),
            audio: true,
            ffmpeg: PathBuf::from("ffmpeg"),
            external_stream: false,
        };
        let stats = SenderStats::default();
        assert_eq!(
            stats.codec(),
            None,
            "a stats object that was never started must not claim a codec"
        );

        let budget = queue_budget(&cfg);
        assert_eq!(
            budget,
            2 * AUDIO_BYTES_PER_SEC,
            "JPEG queues only audio, so the budget is 2 s of PCM"
        );
        publish_facts(&stats, &cfg, budget);
        assert_eq!(
            stats.codec(),
            Some(SenderCodec {
                kind: CodecKind::Jpeg,
                full_chroma: true,
                width: 1280,
                height: 720,
                fps: 60,
            })
        );
        assert_eq!(stats.queue_budget_bytes.load(Ordering::Relaxed), budget);

        // A hardware link's budget is 2 s of its video plus 1 s of audio, and it is not JPEG chroma.
        cfg.codec = LinkCodec::Hardware {
            encoder: "h264_nvenc".into(),
            bitrate_kbps: 6000,
            preset: 6,
        };
        let budget = queue_budget(&cfg);
        assert_eq!(budget, 6000 * 1000 / 8 * 2 + AUDIO_BYTES_PER_SEC);
        publish_facts(&stats, &cfg, budget);
        let codec = stats.codec().expect("published");
        assert_eq!(codec.kind, CodecKind::Stream);
        assert!(!codec.full_chroma);
        assert_eq!(
            (codec.width, codec.height, codec.fps),
            (1280, 720, 60),
            "the wire size and fps are the configured ones"
        );
    }

    /// C2: the gauge rises while a receiver is not taking messages and falls back when its writer
    /// drains them, keeping the high-water mark. `queue_bytes` is the sum over clients and
    /// `queue_bytes_max` the deepest single client, which is what the soak reports.
    #[test]
    fn queue_depth_gauge_rises_for_a_slow_client_and_drains() {
        let stats = SenderStats::default();
        let (slow, _slow_rx, _slow_wake) = test_client();
        let (fast, _fast_rx, _fast_wake) = test_client();
        let (slow_queued, slow_video) = (slow.queued.clone(), slow.video.clone());
        let fast_queued = fast.queued.clone();
        let clients: Clients = Arc::new(Mutex::new(vec![slow, fast]));

        // The writers are not taking messages: one client's ordered queue holds audio plus a stream
        // chunk, the other a PONG, and the slow one also has three pictures waiting in its deque
        // (exactly what `broadcast`/`broadcast_video` leave behind for a stalled receiver).
        slow_queued.store(192 * 1024, Ordering::Relaxed);
        fast_queued.store(64 * 1024, Ordering::Relaxed);
        for _ in 0..VIDEO_QUEUE {
            slow_video.lock().push_back(Arc::new(vec![0u8; 150 * 1024]));
        }
        sample_queues(&clients, &stats);

        assert_eq!(
            stats.queue_bytes.load(Ordering::Relaxed),
            256 * 1024,
            "the sum over clients"
        );
        assert_eq!(
            stats.queue_bytes_max.load(Ordering::Relaxed),
            192 * 1024,
            "the deepest single client"
        );
        assert_eq!(stats.queue_frames.load(Ordering::Relaxed), 3);
        assert_eq!(stats.queue_frames_max.load(Ordering::Relaxed), 3);
        assert!(
            stats
                .stats_line()
                .contains("queue 256 KB (max/client 192 KB)"),
            "{}",
            stats.stats_line()
        );

        // Their writers catch up and drain both queues. The current depth falls to zero; the
        // high-water marks are kept so a report can still see the peak.
        slow_queued.store(0, Ordering::Relaxed);
        fast_queued.store(0, Ordering::Relaxed);
        slow_video.lock().clear();
        sample_queues(&clients, &stats);
        assert_eq!(stats.queue_bytes.load(Ordering::Relaxed), 0);
        assert_eq!(stats.queue_frames.load(Ordering::Relaxed), 0);
        assert_eq!(stats.queue_bytes_max.load(Ordering::Relaxed), 192 * 1024);
        assert_eq!(stats.queue_frames_max.load(Ordering::Relaxed), 3);
    }

    fn jpeg_job(seq: u64, must_send: bool) -> JpegJob {
        JpegJob {
            seq,
            ts: seq * 16_666,
            frame: VideoFrame::new(2, 2, vec![17u8; 2 * 2 * 4]),
            quality: 85,
            must_send,
        }
    }

    /// L16: an encoded picture whose sequence number never completes must not stop the stream for
    /// every receiver. The orderer skips it after a bounded wait and keeps broadcasting, in order.
    #[test]
    fn a_missing_encode_sequence_is_skipped_not_frozen() {
        let mut o = SenderOrderer::new();
        assert_eq!(o.push(0, vec![1], Video::Independent).len(), 1);
        // Sequence 1 never completes; 2 and 3 do.
        assert!(o.push(2, vec![2], Video::Independent).is_empty());
        assert!(o.push(3, vec![3], Video::Independent).is_empty());
        assert_eq!(o.waiting(), 2);
        assert!(o.stalled_for(Instant::now()).is_none(), "just happened");
        assert!(
            o.stalled_for(Instant::now() + ORDERER_STALL + Duration::from_millis(1))
                .is_some(),
            "a second without the picture is a stall"
        );
        let (skipped, count) = o.skip_ahead();
        assert_eq!((skipped, count), (1, 1));
        let ready = o.drain();
        assert_eq!(
            ready.iter().map(|(b, _)| b[0]).collect::<Vec<_>>(),
            vec![2, 3],
            "the waiting pictures still go out, in order"
        );
        assert_eq!(o.waiting(), 0);
        // And the next picture continues without a second stall.
        assert_eq!(o.push(4, vec![4], Video::Independent).len(), 1);
    }

    /// C4: a backed-up JPEG queue keeps the newest couple of pictures and reports the stale ones as
    /// dropped, instead of growing to `workers * 2` and parking every picture a second late.
    #[test]
    fn a_backed_up_jpeg_queue_drops_the_oldest_pictures() {
        let mut queue = std::collections::VecDeque::new();
        let mut dropped = Vec::new();
        // Ten pictures arrive while no worker takes one.
        for seq in 0..10 {
            if let Some(job) = push_jpeg_job(&mut queue, jpeg_job(seq, false)) {
                dropped.push(job.seq);
            }
        }
        assert_eq!(
            dropped,
            (0..8).collect::<Vec<_>>(),
            "the eight oldest are shed"
        );
        assert_eq!(
            queue.iter().map(|j| j.seq).collect::<Vec<_>>(),
            vec![8, 9],
            "the newest two wait, in order"
        );
        assert!(queue.len() <= JPEG_JOB_QUEUE);
        // A worker drains what is left in order; every remaining picture is still encoded.
        assert_eq!(queue.pop_front().map(|j| j.seq), Some(8));
        assert_eq!(queue.pop_front().map(|j| j.seq), Some(9));
        assert!(queue.is_empty());
    }

    /// C4: at nominal load the workers keep up, nothing is dropped, and the order is the source's.
    #[test]
    fn a_normal_jpeg_stream_sends_every_picture_in_order() {
        let mut queue = std::collections::VecDeque::new();
        for seq in 0..100 {
            assert!(
                push_jpeg_job(&mut queue, jpeg_job(seq, false)).is_none(),
                "nothing may be dropped while a worker takes each picture"
            );
            assert_eq!(queue.pop_front().map(|j| j.seq), Some(seq));
        }
        assert!(queue.is_empty());
    }

    /// L13: the two events behind `frames_skipped` are separate counters. The one-frame hand-over
    /// slot (the encoder never asked for the picture) and the JPEG job queue (a queued picture was
    /// replaced) each move only their own number, and the total stays their sum for the soak's gate.
    #[test]
    fn the_two_skip_events_count_separately_and_still_sum() {
        // The real hand-over path: one slot, a receiver connected, nothing draining it.
        let (client, _queue, _woken) = test_client();
        let (frames, _frames_rx) = crossbeam_channel::bounded(1);
        let stats = Arc::new(SenderStats::default());
        stats.clients.store(1, Ordering::Relaxed);
        let sender = LinkSender {
            port: 0,
            wake_addr: SocketAddr::from(([127, 0, 0, 1], 1)),
            stats: stats.clone(),
            queue_budget: Arc::new(AtomicU64::new(0)),
            frames,
            clients: Arc::new(Mutex::new(vec![client])),
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            encoder_proc: None,
            external: None,
            config: Mutex::new(SenderConfig {
                name: "Skip counters".into(),
                codec: LinkCodec::Jpeg {
                    quality: 85,
                    full_chroma: false,
                },
                width: 2,
                height: 2,
                fps: 60,
                port: 0,
                pin: String::new(),
                audio: false,
                ffmpeg: PathBuf::from("ffmpeg"),
                external_stream: false,
            }),
            quality: None,
            audio: Arc::new(AtomicBool::new(false)),
        };
        let frame = VideoFrame::new(2, 2, vec![9u8; 2 * 2 * 4]);
        sender.push_frame(&frame); // fills the slot
        sender.push_frame(&frame); // still full: the encoder never asked for this one
        assert_eq!(stats.frames_skipped_in_flight.load(Ordering::Relaxed), 1);
        assert_eq!(
            stats.frames_encode_shed.load(Ordering::Relaxed),
            0,
            "a hand-over skip is not a queue shed"
        );
        assert_eq!(stats.frames_skipped.load(Ordering::Relaxed), 1);

        // The queued-picture path (what the dispatcher does when `push_jpeg_job` sheds one).
        record_encode_shed(&stats);
        assert_eq!(stats.frames_encode_shed.load(Ordering::Relaxed), 1);
        assert_eq!(
            stats.frames_skipped_in_flight.load(Ordering::Relaxed),
            1,
            "a queue shed is not a hand-over skip"
        );
        assert_eq!(
            stats.frames_skipped.load(Ordering::Relaxed),
            stats.frames_skipped_in_flight.load(Ordering::Relaxed)
                + stats.frames_encode_shed.load(Ordering::Relaxed),
            "the total is still the sum the soak gates on"
        );
    }

    /// C4: the refresh a just-joined client needs is never the picture that is dropped.
    #[test]
    fn a_join_refresh_is_never_dropped() {
        let mut queue = std::collections::VecDeque::new();
        assert!(push_jpeg_job(&mut queue, jpeg_job(0, true)).is_none());
        assert!(push_jpeg_job(&mut queue, jpeg_job(1, false)).is_none());
        // Over the cap: the normal picture is dropped, not the protected refresh at the front.
        let dropped = push_jpeg_job(&mut queue, jpeg_job(2, false)).expect("one drop");
        assert_eq!(dropped.seq, 1);
        assert_eq!(queue.iter().map(|j| j.seq).collect::<Vec<_>>(), vec![0, 2]);
        // If every waiting picture is a refresh, nothing is shed (the queue may exceed the cap until
        // a worker takes one): the join invariant wins over the length bound.
        let dropped = push_jpeg_job(&mut queue, jpeg_job(3, true)).expect("the remaining normal");
        assert_eq!(dropped.seq, 2);
        assert!(push_jpeg_job(&mut queue, jpeg_job(4, true)).is_none());
        assert!(push_jpeg_job(&mut queue, jpeg_job(5, true)).is_none());
        assert_eq!(queue.len(), 4, "join refreshes are never shed");
        assert!(queue.iter().all(|j| j.must_send));
    }
    /// L3: a scaled or 4:4:4 link takes the GPU's YCbCr when the planes are exactly at the link's
    /// size and in its chroma layout. The frame's canvas size is irrelevant (that was the old rule
    /// that forced a BGRA read-back + CPU scale), and the fallback is still the BGRA arm.
    #[test]
    fn a_gpu_yuv_frame_is_taken_at_the_link_size_in_either_chroma_layout() {
        let (w, h) = (1280u32, 720u32);
        let pixels = (w * h) as usize;
        let mut f = VideoFrame::new(1920, 1080, vec![0; 1920 * 1080 * 4]);
        f.nv12_jfif = true;
        let classify = |f: &VideoFrame, full: bool| match jpeg_source(f, w, h, full) {
            JpegSource::GpuYuv(_) => "gpu",
            JpegSource::Bgra => "bgra",
            JpegSource::Empty => "empty",
        };

        f.nv12 = Some(Arc::new(vec![0; pixels * 3 / 2]));
        assert_eq!(
            classify(&f, false),
            "gpu",
            "a 720p 4:2:0 plane set on a 1080p canvas is the scaled link's picture"
        );
        assert_eq!(classify(&f, true), "bgra", "not 4:4:4: fall back");

        f.nv12 = Some(Arc::new(vec![0; pixels * 3]));
        assert_eq!(classify(&f, true), "gpu", "4:4:4 at the link size");
        assert_eq!(classify(&f, false), "bgra", "not 4:2:0: fall back");

        // The encoder's own size (a recording's NV12) is not the link's: fall back.
        f.nv12 = Some(Arc::new(vec![0; 1920 * 1080 * 3 / 2]));
        assert_eq!(classify(&f, false), "bgra");

        // Video-range NV12 is a different colour space; the JPEG path must not take it.
        f.nv12 = Some(Arc::new(vec![0; pixels * 3 / 2]));
        f.nv12_jfif = false;
        assert_eq!(classify(&f, false), "bgra");

        // No planes at all: the CPU picture, exactly as before.
        f.nv12_jfif = true;
        f.nv12 = None;
        assert_eq!(classify(&f, false), "bgra");
    }

    /// A frame with neither picture is the empty arm (an empty sequence answer), not a BGRA encode.
    #[test]
    fn a_frame_with_no_pixels_is_not_counted_as_the_bgra_fallback() {
        let f = VideoFrame {
            width: 64,
            height: 32,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
            changes: None,
        };
        assert!(matches!(jpeg_source(&f, 64, 32, false), JpegSource::Empty));
    }

    // -----------------------------------------------------------------------------------------
    // L14: settings hot-apply
    // -----------------------------------------------------------------------------------------

    fn link_cfg(name: &str, quality: u8) -> SenderConfig {
        SenderConfig {
            name: name.into(),
            codec: LinkCodec::Jpeg {
                quality,
                full_chroma: false,
            },
            width: 320,
            height: 180,
            fps: 30,
            port: 0,
            pin: String::new(),
            audio: true,
            ffmpeg: PathBuf::from("ffmpeg"),
            external_stream: false,
        }
    }

    /// A high-detail picture, so a quality change visibly changes the encoded size.
    fn noisy_frame(seed: u32) -> VideoFrame {
        let (w, h) = (320u32, 180u32);
        let mut data = vec![0u8; (w * h * 4) as usize];
        let mut x = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        for px in data.as_chunks_mut::<4>().0 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            px.copy_from_slice(&[(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8, 255]);
        }
        VideoFrame::new(w, h, data)
    }

    /// Pushes distinct pictures until the receiver has one (the Link receiver is a real one).
    fn wait_for_picture(s: &LinkSender, r: &crate::LinkReceiver, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        let mut seed = 1u32;
        while Instant::now() < end {
            s.push_frame(&noisy_frame(seed));
            seed = seed.wrapping_add(1);
            thread::sleep(Duration::from_millis(20));
            if r.latest_frame().is_some() {
                return true;
            }
        }
        false
    }

    /// Mean wire bytes per *sent* picture over `n` distinct pictures.
    fn bytes_per_sent_picture(s: &LinkSender, r: &crate::LinkReceiver, n: u64) -> u64 {
        let b0 = s.stats.bytes_sent.load(Ordering::Relaxed);
        let f0 = s.stats.frames_sent.load(Ordering::Relaxed);
        let end = Instant::now() + Duration::from_secs(8);
        let mut seed = 10_000u32;
        while s.stats.frames_sent.load(Ordering::Relaxed) < f0 + n && Instant::now() < end {
            s.push_frame(&noisy_frame(seed));
            seed = seed.wrapping_add(1);
            thread::sleep(Duration::from_millis(15));
            // Keep the receiver draining so a full timeline cannot back-pressure anything.
            let _ = r.latest_frame();
        }
        let bytes = s.stats.bytes_sent.load(Ordering::Relaxed) - b0;
        let frames = s.stats.frames_sent.load(Ordering::Relaxed) - f0;
        assert!(frames > 0, "no picture was sent at all");
        bytes / frames
    }

    /// L14's table: quality and audio are hot; every session fact is not, and says why.
    #[test]
    fn the_settings_diff_names_what_is_hot_and_what_needs_a_restart() {
        let base = link_cfg("Table", 92);

        // Identical: nothing.
        assert!(diff_config(&base, &base.clone()).is_noop());

        // Quality only: hot, no restart.
        let mut q = base.clone();
        q.codec = LinkCodec::Jpeg {
            quality: 70,
            full_chroma: false,
        };
        let r = diff_config(&base, &q);
        assert_eq!(r.hot, vec![ApplyField::Quality]);
        assert!(!r.needs_rebuild());

        // Audio on/off: hot, no restart.
        let mut a = base.clone();
        a.audio = false;
        let r = diff_config(&base, &a);
        assert_eq!(r.hot, vec![ApplyField::Audio]);
        assert!(!r.needs_rebuild());

        // Full chroma changes the encoder and the GPU pass: a restart.
        let mut c = base.clone();
        c.codec = LinkCodec::Jpeg {
            quality: 92,
            full_chroma: true,
        };
        assert!(diff_config(&base, &c).needs_rebuild());

        // A codec switch: a restart, and the field is named.
        let mut codec = base.clone();
        codec.codec = LinkCodec::Lossless;
        let r = diff_config(&base, &codec);
        assert!(r.rebuild.iter().any(|(f, _)| *f == ApplyField::Codec));
        assert!(r.hot.is_empty());

        // The frame rate is in the Hello: a restart, not a hot apply.
        let mut fps = base.clone();
        fps.fps = 60;
        let r = diff_config(&base, &fps);
        assert_eq!(r.hot, vec![]);
        assert!(r
            .rebuild
            .iter()
            .any(|(f, why)| *f == ApplyField::Fps && why.contains("Hello")));

        // Port, size, PIN, name: each a restart.
        for (field, mutate) in [
            (
                ApplyField::Port,
                Box::new(|c: &mut SenderConfig| c.port = 47_999) as Box<dyn Fn(&mut SenderConfig)>,
            ),
            (
                ApplyField::Size,
                Box::new(|c: &mut SenderConfig| c.width = 640),
            ),
            (
                ApplyField::Pin,
                Box::new(|c: &mut SenderConfig| c.pin = "1234".into()),
            ),
            (
                ApplyField::Name,
                Box::new(|c: &mut SenderConfig| c.name = "Other".into()),
            ),
            (
                ApplyField::EncoderSource,
                Box::new(|c: &mut SenderConfig| c.external_stream = true),
            ),
        ] {
            let mut next = base.clone();
            mutate(&mut next);
            let r = diff_config(&base, &next);
            assert!(
                r.rebuild.iter().any(|(f, _)| *f == field),
                "{} must need a restart: {:?}",
                field.label(),
                r
            );
        }
    }

    /// L14's headline: a quality change reaches the running encoder, the receiver never reconnects,
    /// and the pictures really do get smaller (the encode path used the new value).
    #[test]
    fn a_quality_change_applies_without_a_reconnect() {
        let base = link_cfg("Hot quality", 92);
        let s = LinkSender::start(base.clone()).expect("sender");
        let r = crate::LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(
            wait_for_picture(&s, &r, 10),
            "the receiver never showed the first picture"
        );
        assert_eq!(s.stats.clients.load(Ordering::Relaxed), 1);

        // Same content, same cadence: the only difference is the quality setting.
        let q92_bytes = bytes_per_sent_picture(&s, &r, 20);

        let mut next = base.clone();
        next.codec = LinkCodec::Jpeg {
            quality: 60,
            full_chroma: false,
        };
        let report = s.apply(&next);
        assert!(!report.needs_rebuild(), "{}", report.summary());
        assert_eq!(report.hot, vec![ApplyField::Quality]);
        assert_eq!(s.stats.quality_target.load(Ordering::Relaxed), 60);
        assert!(
            s.stats.quality.load(Ordering::Relaxed) <= 60,
            "the encoder is at {} after the apply",
            s.stats.quality.load(Ordering::Relaxed)
        );

        let q60_bytes = bytes_per_sent_picture(&s, &r, 20);
        assert!(
            q60_bytes * 10 < q92_bytes * 9,
            "the encode did not use the new quality: {q92_bytes} B -> {q60_bytes} B per picture"
        );

        // Not one reconnection, and the same live session is still showing pictures.
        assert_eq!(r.stats.reconnects.load(Ordering::Relaxed), 0);
        assert_eq!(r.stats.unexpected_disconnects.load(Ordering::Relaxed), 0);
        assert_eq!(s.stats.clients.load(Ordering::Relaxed), 1);
        assert!(r.latest_frame().is_some() || wait_for_picture(&s, &r, 3));
        assert!(r.stats.frames_displayed.load(Ordering::Relaxed) > 0);
    }

    /// L14: audio on/off is hot too, and the ordered-queue budget follows it.
    #[test]
    fn turning_audio_off_applies_live_and_moves_the_queue_budget() {
        let base = link_cfg("Hot audio", 85);
        let s = LinkSender::start(base.clone()).expect("sender");
        assert!(s.audio_enabled());
        let budget_on = s.stats.queue_budget_bytes.load(Ordering::Relaxed);
        assert_eq!(budget_on, 2 * AUDIO_BYTES_PER_SEC);

        let mut off = base.clone();
        off.audio = false;
        let report = s.apply(&off);
        assert!(!report.needs_rebuild(), "{}", report.summary());
        assert_eq!(report.hot, vec![ApplyField::Audio]);
        assert!(!s.audio_enabled(), "the gate closed on the live sender");
        assert_eq!(
            s.stats.queue_budget_bytes.load(Ordering::Relaxed),
            64 * 1024,
            "no audio in the ordered queue: only the 64 KB floor remains"
        );

        let report = s.apply(&base);
        assert_eq!(report.hot, vec![ApplyField::Audio]);
        assert!(s.audio_enabled());
        assert_eq!(
            s.stats.queue_budget_bytes.load(Ordering::Relaxed),
            budget_on,
            "turning it back on restores the budget"
        );
    }

    /// L14: a codec or port change (or any session fact) still needs the restart, and nothing is
    /// half-applied to the live sender before the caller replaces it.
    #[test]
    fn a_codec_or_port_change_still_needs_a_restart_and_is_not_half_applied() {
        let base = link_cfg("Needs restart", 92);
        let s = LinkSender::start(base.clone()).expect("sender");
        for (field, mutate) in [
            (
                ApplyField::Codec,
                Box::new(|c: &mut SenderConfig| c.codec = LinkCodec::Lossless)
                    as Box<dyn Fn(&mut SenderConfig)>,
            ),
            (
                ApplyField::Port,
                Box::new(|c: &mut SenderConfig| c.port = 47_998),
            ),
        ] {
            let mut next = base.clone();
            mutate(&mut next);
            // A hot change in the same apply must not leak into the old sender.
            if field == ApplyField::Codec {
                next.audio = false;
            } else {
                next.codec = LinkCodec::Jpeg {
                    quality: 61,
                    full_chroma: false,
                };
            }
            let report = s.apply(&next);
            assert!(report.needs_rebuild(), "{}: {:?}", field.label(), report);
            assert!(report.rebuild.iter().any(|(f, _)| *f == field));
            assert_eq!(
                s.stats.quality.load(Ordering::Relaxed),
                92,
                "{}: nothing may be half-applied",
                field.label()
            );
            assert_eq!(s.config().port, base.port);
            assert!(s.config().audio, "the audio flag was not applied either");
        }
    }

    /// L11's default decision, pinned so it cannot drift silently.
    ///
    /// The product default stays **q92**. It is the *ceiling* of the new adaptive band (q92 → 85 → 78
    /// → 71 → 67 under a blocked socket), so the audit's actionable objection — "no path back down" —
    /// is closed here; the remaining one is "never measured". q85 is the number the recorded runs used,
    /// but the default and the codec-switch reset are two literals outside this crate
    /// (`crates/ferrous-core/src/settings.rs` `LinkOutputSettings::default`, and
    /// `app/src/settings_ui.rs`'s reset to 92); flipping one without the other would ship an
    /// inconsistent product, so the change belongs to the settings lane as a pair.
    ///
    /// The measurement that settles it, and is still owed: `link_bench jpeg92` vs `jpeg85`
    /// (`cargo run --release -p ferrous-link --example link_bench -- <codec> 30 1920x1080 60`) on the
    /// 7950X3D/4070-Ti-Super sender. q92 is right if it keeps 60 fps (frames_skipped == 0) with the
    /// hand-off p95 no worse than q85 on 1 GbE; q85 becomes the default (in both literals) if q92 costs
    /// frames or bytes the link cannot carry. Until that run exists, this test is the record, and it
    /// fails the moment either default moves so the decision and the run cannot be forgotten.
    #[test]
    fn the_product_default_link_quality_is_the_recorded_decision() {
        match ferrous_core::LinkOutputSettings::default().codec {
            LinkCodec::Jpeg {
                quality,
                full_chroma,
            } => {
                assert_eq!(
                    quality, 92,
                    "AUDIT-LINK-FULL L11: the default Link quality moved; update the decision record \
                     (link_bench jpeg92 vs jpeg85) and this test together"
                );
                assert!(!full_chroma);
            }
            other => panic!("the default Link codec is JPEG, not {other:?}"),
        }
        // The band that makes q92 safe: 92 -> 85 -> 78 -> 71 -> 67, never below 55, never above the
        // setting.
        assert_eq!(adaptive_quality_floor(92), 67);
        assert_eq!(adaptive_quality_floor(85), 60);
        assert_eq!(adaptive_quality_floor(60), 55);
        assert_eq!(
            adaptive_quality_floor(40),
            40,
            "a low setting has nothing to give"
        );
        assert_eq!(adaptive_quality_floor(100), 75);
    }

    // -----------------------------------------------------------------------------------------
    // L11: bandwidth estimate and adaptive quality
    // -----------------------------------------------------------------------------------------

    fn tick_quality(q: &QualityState, est: &mut SocketEstimate, s: SocketSample) -> u8 {
        est.record(&s);
        q.tick(est.classify(&s))
    }

    /// The measure of the whole controller: a blocked socket visibly lowers the estimate, quality
    /// follows it down inside the band and climbs back when the socket recovers, and the transition
    /// count over the whole run is bounded (no flapping at either end).
    #[test]
    fn the_estimate_falls_when_the_socket_blocks_and_quality_follows_without_flapping() {
        let q = QualityState::new(92, true);
        let mut est = SocketEstimate::new();
        let healthy = SocketSample {
            delivered_bps: 5.0e6,
            offered_bps: 5.1e6,
            blocked_ms: 0,
            queue_frac: 0.0,
            video_saturated: false,
        };
        let blocked = SocketSample {
            delivered_bps: 0.8e6,
            offered_bps: 5.0e6,
            blocked_ms: 140,
            queue_frac: 0.6,
            video_saturated: true,
        };
        let clean = SocketSample {
            delivered_bps: 5.0e6,
            offered_bps: 5.0e6,
            blocked_ms: 0,
            queue_frac: 0.0,
            video_saturated: false,
        };

        // Ten healthy seconds: nothing moves.
        for _ in 0..10 {
            assert_eq!(tick_quality(&q, &mut est, healthy), 92);
        }
        let healthy_estimate = est.delivered_bps();
        assert!(healthy_estimate > 4.5e6, "{healthy_estimate}");

        // The socket blocks for twenty seconds.
        for _ in 0..20 {
            tick_quality(&q, &mut est, blocked);
        }
        let blocked_estimate = est.delivered_bps();
        assert!(
            blocked_estimate < healthy_estimate * 0.5,
            "the estimate must fall when the socket blocks: {healthy_estimate} -> {blocked_estimate}"
        );
        assert_eq!(q.effective(), 67, "down to the q92 band's floor");
        assert_eq!(q.down_steps(), 4, "92 -> 85 -> 78 -> 71 -> 67");
        assert_eq!(
            q.up_steps(),
            0,
            "nothing climbs while the socket is blocked"
        );
        assert!(q.floor() >= QUALITY_FLOOR && q.floor() <= 92);

        // Forty clean seconds: it climbs back, but not above the user's setting.
        for _ in 0..40 {
            tick_quality(&q, &mut est, clean);
        }
        assert_eq!(q.effective(), 92);
        assert_eq!(q.down_steps(), 4, "no further down step after recovery");
        assert_eq!(q.up_steps(), 9, "67 -> 92 in three-point steps");
        assert!(
            q.down_steps() + q.up_steps() <= 13,
            "the whole run may only have 13 transitions: {}/{}",
            q.down_steps(),
            q.up_steps()
        );
        assert!(est.delivered_bps() > 4.5e6, "the estimate recovered");

        // A borderline link (a congested blip, then a soft/neutral sample, alternating) must not move
        // at all: each Neutral sample clears the streak, so no threshold is ever crossed twice in a
        // row. This is the dead band, not luck.
        let blip = SocketSample {
            delivered_bps: 5.0e6,
            offered_bps: 5.0e6,
            blocked_ms: 0,
            queue_frac: 0.6,
            video_saturated: false,
        };
        let borderline = SocketSample {
            delivered_bps: 5.0e6,
            offered_bps: 5.0e6,
            blocked_ms: 0,
            queue_frac: 0.2,
            video_saturated: false,
        };
        for i in 0..20 {
            let s = if i % 2 == 0 { blip } else { borderline };
            assert_eq!(tick_quality(&q, &mut est, s), 92, "borderline sample {i}");
        }
        assert_eq!(q.down_steps(), 4, "the dead band prevents oscillation");
        assert_eq!(q.up_steps(), 9);

        // A controller that is off pins the setting, even under congestion.
        let fixed = QualityState::new(80, false);
        for _ in 0..10 {
            assert_eq!(fixed.tick(Congestion::Congested), 80);
        }
        assert_eq!(fixed.down_steps(), 0);
    }

    /// The estimate classifies the two extreme samples the way the controller needs, and a link with
    /// nothing on it is never declared clean (an idle scene must not lift quality).
    #[test]
    fn the_estimate_classifies_idle_clean_and_blocked() {
        let mut est = SocketEstimate::new();
        let idle = SocketSample::default();
        assert_eq!(est.classify(&idle), Congestion::Neutral);

        let clean = SocketSample {
            delivered_bps: 2.0e6,
            offered_bps: 2.0e6,
            blocked_ms: 0,
            queue_frac: 0.0,
            video_saturated: false,
        };
        est.record(&clean);
        assert_eq!(est.classify(&clean), Congestion::Clean);

        let blocked = SocketSample {
            delivered_bps: 0.2e6,
            offered_bps: 2.0e6,
            blocked_ms: 150,
            queue_frac: 0.7,
            video_saturated: true,
        };
        est.record(&blocked);
        assert_eq!(est.classify(&blocked), Congestion::Congested);

        // A write stuck in the kernel accepts nothing for a whole window. Even with no ordered queue
        // occupancy and no completed (long) write yet, that gap alone is congestion.
        let stuck = SocketSample {
            delivered_bps: 0.0,
            offered_bps: 2.0e6,
            blocked_ms: 0,
            queue_frac: 0.0,
            video_saturated: false,
        };
        est.record(&stuck);
        assert_eq!(
            est.classify(&stuck),
            Congestion::Congested,
            "a socket that accepted nothing while 2 MB/s was offered is congested"
        );

        // A video deque at its cap with no blocking is a soft signal, not congestion: two such
        // seconds must not step quality down.
        let q = QualityState::new(92, true);
        let mut e2 = SocketEstimate::new();
        let saturated = SocketSample {
            delivered_bps: 2.0e6,
            offered_bps: 2.0e6,
            blocked_ms: 0,
            queue_frac: 0.0,
            video_saturated: true,
        };
        for _ in 0..5 {
            assert_eq!(tick_quality(&q, &mut e2, saturated), 92);
        }
        assert_eq!(q.down_steps(), 0);

        // The same saturated deque while writes are slow *is* the hard signal the controller's
        // documentation names: two seconds of shedding plus >25 ms writes must step down.
        let q = QualityState::new(92, true);
        let mut e3 = SocketEstimate::new();
        let saturated_slow = SocketSample {
            delivered_bps: 2.0e6,
            offered_bps: 2.0e6,
            blocked_ms: 40,
            queue_frac: 0.0,
            video_saturated: true,
        };
        for _ in 0..2 {
            tick_quality(&q, &mut e3, saturated_slow);
        }
        assert_eq!(q.effective(), 85, "92 -> 85 after two congested seconds");
        assert_eq!(q.down_steps(), 1);
    }

    // -----------------------------------------------------------------------------------------
    // C14: blocking accept with a stop wake-up
    // -----------------------------------------------------------------------------------------

    fn percentile(mut v: Vec<Duration>, p: f64) -> Duration {
        v.sort();
        let i = ((v.len() as f64 - 1.0) * p).round() as usize;
        v[i]
    }

    /// C14's **mechanism**, not a stopwatch: a blocking `accept()` sleeps in the kernel and is
    /// released by the joining connection, so the accept loop never takes the `WouldBlock`/sleep path.
    /// The pre-C14 loop polled a non-blocking listener every 30 ms and incremented `accept_polls`
    /// while idle, so a 30 ms poll still fails this test. Wall-clock latency is printed for diagnosis
    /// only: a percentile of scheduler latency cannot be a gate on a loaded machine.
    #[test]
    fn an_accepted_connection_is_taken_without_a_poll_delay() {
        let s = LinkSender::start(link_cfg("Accept wake", 85)).expect("sender");
        // Give the accept thread time to reach its wait. With the old poll it would have taken the
        // WouldBlock arm (and counted it) in the first iteration; a blocking accept is asleep and
        // cannot. Waiting is the observation window for the *regression* direction; it can never
        // make the blocking design fail, however the test thread is scheduled.
        let deadline = Instant::now() + Duration::from_millis(300);
        while s.stats.accept_polls.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            s.stats.accept_polls.load(Ordering::Relaxed),
            0,
            "the accept path polled; a blocking accept must be woken by the connection, not \
             discovered by a 30 ms poll"
        );

        let addr = SocketAddr::from(([127, 0, 0, 1], s.port));
        let mut samples = Vec::new();
        for i in 0..10 {
            let before = s.stats.connections.load(Ordering::Relaxed);
            let t = Instant::now();
            // A raw connection, no handshake: only the accept wake is exercised.
            let stream = TcpStream::connect(addr).expect("connect");
            let deadline = Instant::now() + Duration::from_secs(1);
            while s.stats.connections.load(Ordering::Relaxed) == before {
                assert!(
                    Instant::now() < deadline,
                    "the accept never saw connection {i}"
                );
                thread::sleep(Duration::from_micros(200));
            }
            samples.push(t.elapsed());
            drop(stream);
            thread::sleep(Duration::from_millis(10));
        }
        // The mechanism again, now under join traffic: ten accepts, not one poll.
        assert_eq!(
            s.stats.accept_polls.load(Ordering::Relaxed),
            0,
            "an accept took the poll path during the joins"
        );
        let p50 = percentile(samples.clone(), 0.5);
        let max = *samples.iter().max().unwrap();
        eprintln!(
            "accept wake p50 {p50:?}, max {max:?} over 10 joins (diagnostic only; the gate is \
             accept_polls == 0)"
        );
    }

    /// C14: stopping a sender whose accept thread is blocked in `accept()` returns promptly instead of
    /// hanging on the socket; the meter also wakes every 100 ms now, so the join is not held for a
    /// second by its sleep.
    #[test]
    fn stopping_a_blocked_accept_returns_promptly() {
        let s = LinkSender::start(link_cfg("Stop wake", 85)).expect("sender");
        // Let the accept thread reach `accept()`.
        thread::sleep(Duration::from_millis(50));
        let (tx, rx) = std::sync::mpsc::channel();
        let h = thread::spawn(move || {
            let t = Instant::now();
            drop(s);
            let _ = tx.send(t.elapsed());
        });
        let took = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stop did not return: the blocked accept was not woken");
        h.join().unwrap();
        eprintln!("stop with a blocked accept took {took:?}");
        assert!(
            took < Duration::from_millis(1500),
            "stop took {took:?} (about 1 s was the old bound, from the meter's sleep)"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Staged-record accounting (the record layer batches audio until the next picture)
    // -----------------------------------------------------------------------------------------

    /// The new gauge over a real run: a frame-only stretch leaves it at zero (a picture is written by
    /// its own `send`), audio after the picture stages and shows up, and the next picture's write
    /// clears it. The staged record has already left the ordered queue, so this is the bytes
    /// `queue_bytes` no longer counts.
    #[test]
    fn staged_bytes_appear_in_the_gauge_and_clear_when_the_batch_is_written() {
        let s = LinkSender::start(link_cfg("Staged gauge", 85)).expect("sender");
        let r = crate::LinkReceiver::start(
            &format!("127.0.0.1:{}", s.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(wait_for_picture(&s, &r, 10), "no receiver ever connected");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            s.stats.staged_bytes.load(Ordering::Relaxed),
            0,
            "a picture closes its own batch and is never staged"
        );

        // Audio with no picture behind it: the record layer stages it until the hold or the next
        // picture. 10 ms chunks, so the hold flushes every few chunks while the test watches.
        let chunk = vec![0.1f32; 960];
        let mut seen = Vec::new();
        for _ in 0..20 {
            s.push_audio(&chunk);
            thread::sleep(Duration::from_millis(10));
            seen.push(s.stats.staged_bytes.load(Ordering::Relaxed));
        }
        assert!(
            seen.iter().any(|&v| v > 0),
            "the staged audio never appeared in the gauge: {seen:?}"
        );
        assert!(
            seen.iter().all(|&v| v < 128 * 1024),
            "the staged gauge cannot exceed the 64 KB batch cap plus one record: {seen:?}"
        );

        // The next picture closes the batch: the staged record is written and the gauge returns to 0.
        s.push_frame(&noisy_frame(3));
        let deadline = Instant::now() + Duration::from_secs(3);
        while s.stats.staged_bytes.load(Ordering::Relaxed) != 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            s.stats.staged_bytes.load(Ordering::Relaxed),
            0,
            "the picture's write should have cleared the staged bytes: {seen:?}"
        );
        assert!(
            s.stats.staged_bytes_max.load(Ordering::Relaxed) > 0,
            "the peak staged batch is published"
        );
    }

    /// The classifier's input excludes the staged bytes, and the arithmetic that makes that necessary:
    /// the gauge is a sum over clients while the budget is per client, so folding staged batches in
    /// could cross 50 % on a healthy link.
    #[test]
    fn staged_bytes_are_not_part_of_the_congestion_input() {
        let mut cfg = link_cfg("Staged classifier", 85);
        cfg.audio = true;
        let budget = queue_budget(&cfg);
        assert_eq!(budget, 2 * AUDIO_BYTES_PER_SEC);

        let stats = SenderStats::default();
        stats.queue_bytes.store(2 * 1024, Ordering::Relaxed);
        stats.staged_bytes.store(64 * 1024, Ordering::Relaxed);
        let frac = stats.ordered_queue_frac(budget);
        assert!((frac - 2048.0 / budget as f64).abs() < 1e-12, "{frac}");
        assert!(frac < 0.01, "a healthy ordered queue is tiny: {frac}");

        // Four clients at the 64 KB batch cap do not move the classifier's input at all.
        stats.staged_bytes.store(4 * 64 * 1024, Ordering::Relaxed);
        assert_eq!(stats.ordered_queue_frac(budget), frac);

        // If staged bytes *were* folded in, that sum would cross the hard 50 % threshold with nothing
        // wrong on the link: the sum-over-clients vs per-client-budget mismatch. This is the reason
        // they are published but excluded.
        let naive = (stats.queue_bytes.load(Ordering::Relaxed)
            + stats.staged_bytes.load(Ordering::Relaxed)) as f64
            / budget as f64;
        assert!(naive > 0.50, "naive fraction {naive}");

        // A healthy sample built from the published gauge is clean, not congested.
        let mut est = SocketEstimate::new();
        let sample = SocketSample {
            delivered_bps: 5.0e6,
            offered_bps: 5.0e6,
            blocked_ms: 0,
            queue_frac: frac,
            video_saturated: false,
        };
        est.record(&sample);
        assert_eq!(est.classify(&sample), Congestion::Clean);
    }

    /// The exact token the soak parses. `staged N KB (max/client M KB)` sits beside the queue gauge and
    /// does not change any existing token.
    #[test]
    fn the_stats_line_names_the_staged_gauge() {
        let stats = SenderStats::default();
        stats.staged_bytes.store(5 * 1024, Ordering::Relaxed);
        stats.staged_bytes_max.store(6 * 1024, Ordering::Relaxed);
        let line = stats.stats_line();
        assert!(
            line.contains("staged 5 KB (max/client 6 KB)"),
            "the soak's staged token is missing: {line}"
        );
        assert!(line.contains("queue 0 KB (max/client 0 KB)"), "{line}");
    }

    /// HUNT-RSS §13's release must be confirmable from the one line a soak or a report parses, not
    /// only from the e2e assertions.
    #[test]
    fn the_stats_line_names_the_scratch_release() {
        let stats = SenderStats::default();
        stats
            .encoder_scratch_bytes
            .store(217_800_000, Ordering::Relaxed);
        stats.encoder_scratch_released.store(14, Ordering::Relaxed);
        stats
            .encoder_scratch_bytes_released
            .store(217_800_000, Ordering::Relaxed);
        stats.encoder_idle_releases.store(1, Ordering::Relaxed);
        stats.encoder_scratch_reacquired.store(3, Ordering::Relaxed);
        let line = stats.stats_line();
        assert!(
            line.contains(
                "scratch 217.8 MB now, released 14 worker(s) (217.8 MB) in 1 episode(s), reacquired 3"
            ),
            "the scratch token is missing: {line}"
        );
        assert!(
            line.contains("lossless scratch released 0 buffer(s) (0.0 MB)"),
            "{line}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // HUNT-RSS §13: the static Link's encode scratch release and its bound
    // -----------------------------------------------------------------------------------------

    /// The release edge and its **bound**, on an injected clock (no sleeping, no real timer):
    ///
    /// * no release before the threshold, one release on the edge, nothing more in that episode;
    /// * a release followed by a picture within the churn window doubles the threshold, so a scene
    ///   that changes every 3 s releases **once** and then never again;
    /// * the cooldown and the cap hold, and a genuinely idle link still releases.
    #[test]
    fn idle_scratch_policy_releases_on_the_edge_and_never_thrashes() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);

        // Nothing to release while pictures keep arriving: a job every second is not idle.
        let mut p = ScratchIdle::new(t0);
        for i in 1..=10 {
            p.job(at(i * 900));
            assert!(!p.poll(at(i * 900 + 100)), "a changed picture is not idle");
        }

        // 2 s of repeats after the last job: the edge fires exactly once, then stays quiet.
        assert!(!p.poll(at(10_900)), "1.9 s is below the 2 s threshold");
        assert!(p.poll(at(11_000)), "the idle edge fires at 2 s");
        assert!(!p.poll(at(12_000)), "one release per episode");
        assert!(!p.poll(at(60_000)), "an idle link does not re-release");
        assert_eq!(p.idle_after, Duration::from_secs(2));

        // Churn: a picture 1 s after the release (a scene changing every 3 s). The threshold
        // doubles, so the same pattern never fires again - at most one wasted allocation.
        p.job(at(12_000));
        assert_eq!(
            p.idle_after,
            Duration::from_secs(4),
            "a release followed by a picture inside the churn window doubles the threshold"
        );
        let mut releases = 0;
        for cycle in 0..40u64 {
            let base = 12_000 + cycle * 3_000;
            p.job(at(base));
            for i in 1..30 {
                if p.poll(at(base + i * 100)) {
                    releases += 1;
                }
            }
        }
        assert_eq!(
            releases, 0,
            "a scene that changes every 3 s released again after the first churn"
        );
        assert_eq!(
            p.idle_after,
            Duration::from_secs(4),
            "no further release means no further backoff"
        );

        // A link that goes genuinely idle still releases: the threshold is the backoff's cap, not
        // "never". Each churn event releases, is followed by a picture 0.5 s later, and the next
        // release is stepped past the cooldown as well as the new threshold.
        let mut q = ScratchIdle::new(t0);
        let mut now = t0 + Duration::from_secs(2);
        assert!(q.poll(now), "2 s of quiet releases at the base threshold");
        for want in [4u64, 8, 16] {
            now += Duration::from_millis(500);
            q.job(now);
            assert_eq!(q.idle_after, Duration::from_secs(want));
            // Past the new threshold *and* the cooldown (the 16 s case is longer than the 10 s
            // cooldown, so advance from the threshold).
            now += q.idle_after.max(SCRATCH_MIN_INTERVAL) + Duration::from_secs(1);
            assert!(q.poll(now), "release at {want} s");
        }
        // One more churn event hits the ceiling instead of doubling past it.
        now += Duration::from_millis(500);
        q.job(now);
        assert_eq!(q.idle_after, SCRATCH_IDLE_AFTER_MAX);
        now += Duration::from_secs(31);
        assert!(q.poll(now), "a long idle still releases at the cap");

        // The cooldown: a release and then another idle inside SCRATCH_MIN_INTERVAL waits, and
        // releases as soon as the cooldown ends instead of dropping the episode.
        let mut c = ScratchIdle::new(t0);
        assert!(c.poll(at(2_000)));
        c.job(at(2_100)); // threshold -> 4 s, cooldown until 12 s
        assert!(
            !c.poll(at(6_100)),
            "4 s of quiet, but inside the 10 s cooldown"
        );
        assert!(
            c.poll(at(12_200)),
            "the same idle episode releases once the cooldown ends"
        );
    }
}
