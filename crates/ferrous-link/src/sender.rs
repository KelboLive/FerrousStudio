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
    pub frames_sent: AtomicU64,
    /// Frames a receiver couldn't take in time (per receiver, summed).
    pub frames_dropped: AtomicU64,
    /// Frames skipped because the encoder was still busy.
    pub frames_skipped: AtomicU64,
    /// FFmpeg Hardware path: frames not fed to the encoder because the picture had not changed.
    /// A still image used to be re-encoded at the full Link frame rate; now only the once-a-second
    /// refresh (and real changes) reach FFmpeg, so this counts the work that no longer happens.
    pub frames_static_skipped: AtomicU64,
    pub bytes_sent: AtomicU64,
    /// JPEG quality in use.
    pub quality: AtomicU32,
    pub kbps: AtomicU32,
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

    /// One line with the sender counters, matching the receiver's [`crate::ReceiverStats::stats_line`]
    /// for the `FERROUS_PERF_LOG` timer. Formats (allocates) only when called.
    pub fn stats_line(&self) -> String {
        format!(
            "clients {} | sent {} dropped {} skipped {} static {} | {} kbps | quality {} | queue {} KB (max/client {} KB) / {} video (max {}) | kernel buffers {} / {} KB | gpu-yuv {} bgra {} | orderer stalls {}",
            self.clients.load(Ordering::Relaxed),
            self.frames_sent.load(Ordering::Relaxed),
            self.frames_dropped.load(Ordering::Relaxed),
            self.frames_skipped.load(Ordering::Relaxed),
            self.frames_static_skipped.load(Ordering::Relaxed),
            self.kbps.load(Ordering::Relaxed),
            self.quality.load(Ordering::Relaxed),
            self.queue_bytes.load(Ordering::Relaxed) / 1024,
            self.queue_bytes_max.load(Ordering::Relaxed) / 1024,
            self.queue_frames.load(Ordering::Relaxed),
            self.queue_frames_max.load(Ordering::Relaxed),
            self.kernel_sndbuf_bytes.load(Ordering::Relaxed) / 1024,
            self.kernel_rcvbuf_bytes.load(Ordering::Relaxed) / 1024,
            self.frames_from_gpu_yuv.load(Ordering::Relaxed),
            self.frames_from_bgra.load(Ordering::Relaxed),
            self.orderer_stalls.load(Ordering::Relaxed),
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
    /// Lossless: this receiver missed a delta and needs a keyframe first.
    needs_key: bool,
    /// Hardware stream: hasn't been given a keyframe yet, so gets nothing
    /// until the next one (a decoder joining mid-GOP shows nothing).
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
}

/// FFmpeg Hardware path: how often an unchanged picture is re-sent. One per second keeps the
/// stream from going silent and matches the JPEG/Lossless REPEAT refresh and the in-process
/// encoder's 1 s keyframe, so a decoder that joined at a keyframe keeps getting pictures.
const STATIC_REFRESH: Duration = Duration::from_secs(1);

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
    pub stats: Arc<SenderStats>,
    /// See [`queue_budget`]: the ordered-queue cap for this codec/bitrate.
    queue_budget: u64,
    frames: Sender<(VideoFrame, u64)>,
    clients: Clients,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    encoder_proc: Option<Arc<Mutex<Child>>>,
    external: Option<Sender<Vec<u8>>>,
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

/// Sends a chunk of the hardware stream. Receivers that have just joined get
/// it only from a keyframe on, preceded by the stream's tables (`join`).
fn broadcast_stream(
    clients: &Clients,
    stats: &SenderStats,
    budget: u64,
    all: Vec<u8>,
    join: Option<Vec<u8>>,
) {
    let all = Arc::new(protocol::frame(kind::STREAM, &all));
    let join = join.map(|j| Arc::new(protocol::frame(kind::STREAM, &j)));
    let mut cs = clients.lock();
    cs.retain_mut(|c| {
        if !c.alive.load(Ordering::Relaxed) {
            return false;
        }
        let behind = c.queued.load(Ordering::Relaxed);
        if behind > budget {
            // The ordered stream cannot be trimmed without breaking the decoder, so the slow
            // client is cut instead; its reconnect waits for a keyframe (`stream_wait`).
            log::warn!(
                "Ferrous Link: a receiver fell behind the live stream ({} KB queued, over the {} \
                 KB budget); disconnecting it so it rejoins on a keyframe",
                behind / 1024,
                budget / 1024
            );
            stats.queue_cuts.fetch_add(1, Ordering::Relaxed);
            let _ = c.stream.shutdown(Shutdown::Both);
            return false;
        }
        let body = if c.stream_wait {
            match &join {
                Some(j) => {
                    c.stream_wait = false;
                    j.clone()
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
        if kind == Video::Delta && c.needs_key {
            want_key = true;
            return true; // a delta is useless until it has a keyframe
        }
        let replaced = {
            let mut q = c.video.lock();
            if kind == Video::Repeat && !q.is_empty() {
                return true; // the pending frame already carries the picture
            }
            q.push_back(body.clone());
            if q.len() > VIDEO_QUEUE {
                q.pop_front()
            } else {
                None
            }
        };
        if replaced.is_some() {
            stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
            if matches!(kind, Video::Key | Video::Delta) {
                // The replaced frame was part of the delta chain.
                c.needs_key = kind == Video::Delta;
                want_key |= c.needs_key;
            }
        }
        if kind == Video::Key {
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
        listener.set_nonblocking(true)?;
        let stats = Arc::new(SenderStats::default());
        let clients: Clients = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let force_key = Arc::new(AtomicBool::new(false));
        // The ordered queue's cap is derived from this Link's codec/bitrate (`queue_budget`).
        let queue_budget = queue_budget(&cfg);
        // Publish the fixed facts once, so the UI can name the codec and compare the live queue
        // gauge against the budget the sender actually enforces (AUDIT-LINK C2 / the receiver-side
        // telemetry pass).
        publish_facts(&stats, &cfg, queue_budget);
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
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(30)),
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
            LinkCodec::Jpeg {
                quality,
                full_chroma,
            } => {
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
                let (w, h) = (cfg.width, cfg.height);
                for i in 0..workers {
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
                        // Pop the oldest waiting picture (the queue itself drops stale ones).
                        while wake_rx.recv().is_ok() {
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
                        }
                    })?);
                }
                {
                    let (clients, stats) = (clients.clone(), stats.clone());
                    threads.push(thread::Builder::new().name("link-order".into()).spawn(
                        move || {
                            let mut orderer = SenderOrderer::new();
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
                                        log::warn!(
                                            "Ferrous Link: the encode orderer waited {} ms for a \
                                             missing picture (stall {}); skipped {skipped} \
                                             sequence number(s) so the picture keeps moving",
                                            waited.as_millis(),
                                            count
                                        );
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
                let (stats, force_key) = (stats.clone(), force_key.clone());
                stats.quality.store(quality as u32, Ordering::Relaxed);
                threads.push(thread::Builder::new().name("link-dispatch".into()).spawn(
                    move || {
                        let q = quality;
                        let mut last: Option<Arc<Vec<u8>>> = None;
                        for (seq, (f, ts)) in frames_rx.into_iter().enumerate() {
                            let seq = seq as u64;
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
                            } else {
                                last = Some(pixels);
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
                                    stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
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
                let (clients, stats, force_key) =
                    (clients.clone(), stats.clone(), force_key.clone());
                let (w, h) = (cfg.width, cfg.height);
                threads.push(thread::Builder::new().name("link-encode".into()).spawn(
                    move || {
                        ferrous_core::cpu::background_thread_priority();
                        let mut enc = LosslessEncoder::default();
                        let mut last: Option<Arc<Vec<u8>>> = None;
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
                                continue;
                            }
                            last = Some(f.data.clone());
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
                let budget = queue_budget;
                threads.push(thread::Builder::new().name("link-stream".into()).spawn(
                    move || {
                        let mut buf = vec![0u8; 64 * 1024];
                        let mut scan = crate::ts::Scanner::default();
                        loop {
                            match stdout.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    let packets = scan.feed(&buf[..n]);
                                    if packets.is_empty() {
                                        continue;
                                    }
                                    // Where a keyframe starts in this chunk, a new
                                    // receiver can join: tables first, then from there.
                                    let join = packets
                                        .iter()
                                        .position(|p| p.1 == crate::ts::Packet::Keyframe)
                                        .and_then(|at| {
                                            let (pat, pmt) = (scan.pat?, scan.pmt?);
                                            let mut j = Vec::with_capacity(
                                                crate::ts::PACKET * (packets.len() - at + 2),
                                            );
                                            j.extend_from_slice(&pat);
                                            j.extend_from_slice(&pmt);
                                            for p in &packets[at..] {
                                                j.extend_from_slice(&p.0);
                                            }
                                            Some(j)
                                        });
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
                                    let join = join.map(|mut j| {
                                        let mut v = protocol::now_us().to_be_bytes().to_vec();
                                        v.append(&mut j);
                                        v
                                    });
                                    broadcast_stream(&clients, &stats, budget, all, join);
                                }
                            }
                        }
                    },
                )?);
            }
        }

        // Bandwidth meter.
        {
            let (stats, stop, queue_clients) = (stats.clone(), stop.clone(), clients.clone());
            threads.push(thread::spawn(move || {
                // Mirrors the receiver's opt-in perf line. `frames_static_skipped` is the number
                // that shows the FFmpeg Hardware path is now skipping a still picture.
                let perf_log =
                    std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
                let mut last_line = Instant::now();
                let mut last = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(1));
                    // C2: the send-queue gauge shares this tick (it is already a 1 Hz sample).
                    sample_queues(&queue_clients, &stats);
                    let now = stats.bytes_sent.load(Ordering::Relaxed);
                    stats
                        .kbps
                        .store(((now - last) * 8 / 1000) as u32, Ordering::Relaxed);
                    last = now;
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
            stats,
            queue_budget,
            frames: frames_tx,
            clients,
            stop,
            threads,
            encoder_proc,
            external,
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
            self.stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Interleaved 48 kHz stereo f32, sent as 16-bit PCM.
    pub fn push_audio(&self, samples: &[f32]) {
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
            self.queue_budget,
            protocol::frame(kind::AUDIO, &payload),
        );
    }
}

impl Drop for LinkSender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
        thread::Builder::new()
            .name("link-send".into())
            .spawn(move || {
                let mut w = protocol::MessageWriter::new(writer);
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
                    if w.send(&mut tx_cipher, &body).is_err() {
                        break;
                    }
                }
                alive.store(false, Ordering::Relaxed);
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
    let reader_stop = stop.clone();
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
        needs_key: false,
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
        };
        assert!(matches!(jpeg_source(&f, 64, 32, false), JpegSource::Empty));
    }
}
