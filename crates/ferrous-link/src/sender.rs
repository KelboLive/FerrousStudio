//! Sending side: accepts receivers, encodes frames once, fans them out.

use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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

/// Live numbers for the UI and the stats dock.
#[derive(Default)]
pub struct SenderStats {
    pub clients: AtomicU32,
    pub frames_sent: AtomicU64,
    /// Frames a receiver couldn't take in time (per receiver, summed).
    pub frames_dropped: AtomicU64,
    /// Hardware-stream chunks dropped from a receiver's queue (it was behind).
    pub stream_dropped: AtomicU64,
    /// Audio chunks dropped from a receiver's queue (it was behind).
    pub audio_dropped: AtomicU64,
    /// Frames skipped because the encoder was still busy.
    pub frames_skipped: AtomicU64,
    pub bytes_sent: AtomicU64,
    /// JPEG quality in use.
    pub quality: AtomicU32,
    pub kbps: AtomicU32,
    /// JPEGs made straight from the GPU's YCbCr (no BGRA read-back, no colour conversion).
    pub frames_from_gpu_yuv: AtomicU64,
}

/// One receiver's outgoing queues.
///
/// Video goes through a one-frame slot: a new frame replaces one that hasn't
/// been sent yet, so a receiver that falls behind gets the newest picture
/// instead of a growing backlog (that backlog was what made latency climb to
/// hundreds of milliseconds). Audio and the hardware codec's byte stream are
/// kept per class, each with its own byte budget and drop-oldest semantics, so
/// a stalled stream can never push out audio (or the other way round). The
/// control queue (pongs) is small and timely.
struct Client {
    /// Pongs: small, rare, never dropped. Kept here so the writer's channel stays open for the
    /// client's lifetime (dropping it ends the writer).
    _ctrl: Sender<Arc<Vec<u8>>>,
    stream_q: Arc<Mutex<ClassQueue>>,
    audio_q: Arc<Mutex<ClassQueue>>,
    /// Bytes waiting in `stream_q` and `audio_q` together.
    queued: Arc<AtomicU64>,
    video: Arc<Mutex<std::collections::VecDeque<Arc<Vec<u8>>>>>,
    wake: Sender<()>,
    /// When the writer last put a message on the wire, µs on [`clock_us`].
    progress: Arc<AtomicU64>,
    /// Lossless: this receiver missed a delta and needs a keyframe first.
    needs_key: bool,
    /// Hardware stream: hasn't been given a keyframe yet, so gets nothing
    /// until the next one (a decoder joining mid-GOP shows nothing).
    stream_wait: bool,
    stream: TcpStream,
}

/// A receiver's messages of one class, oldest first, bounded by bytes.
#[derive(Default)]
struct ClassQueue {
    q: std::collections::VecDeque<Arc<Vec<u8>>>,
    bytes: u64,
}

impl ClassQueue {
    /// Queues `body`, dropping the oldest chunks to stay within `budget` (a live stream is better
    /// served by its newest chunks). Returns how many chunks and bytes were dropped.
    fn push(&mut self, body: Arc<Vec<u8>>, budget: u64) -> (u64, u64) {
        let mut dropped = (0u64, 0u64);
        while !self.q.is_empty() && self.bytes + body.len() as u64 > budget {
            let Some(old) = self.q.pop_front() else {
                break;
            };
            let n = old.len() as u64;
            self.bytes = self.bytes.saturating_sub(n);
            dropped = (dropped.0 + 1, dropped.1 + n);
        }
        self.bytes += body.len() as u64;
        self.q.push_back(body);
        dropped
    }

    fn pop(&mut self) -> Option<Arc<Vec<u8>>> {
        let body = self.q.pop_front()?;
        self.bytes = self.bytes.saturating_sub(body.len() as u64);
        Some(body)
    }

    fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}

/// Hard cap on everything queued for one receiver: past this it has stalled
/// completely and is disconnected.
const QUEUE_BUDGET: u64 = 48 * 1024 * 1024;

/// Byte budgets per ordered class: a few seconds of the hardware stream (a
/// 20 Mbit/s stream is 2.5 MB/s) and a couple of seconds of audio (48 kHz
/// stereo PCM is 192 KB/s). Older chunks are dropped first.
const STREAM_BUDGET: u64 = 3 * 1024 * 1024;
const AUDIO_BUDGET: u64 = 384 * 1024;

/// A receiver that hasn't put a queued chunk on the wire for this long is gone
/// (or far too slow): close it instead of holding minutes of stale video.
const STALL_TIMEOUT_US: u64 = 1_000_000;

/// Monotonic microseconds, shared by the queues and their writers.
fn clock_us() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Video frames that may wait for one receiver (about 50 ms at 60 fps).
/// A momentary network hiccup is absorbed without losing a frame; a
/// receiver further behind sheds its oldest frames instead of piling up lag.
const VIDEO_QUEUE: usize = 3;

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
    frames: Sender<VideoFrame>,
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

fn codec_kind(c: &LinkCodec) -> CodecKind {
    match c {
        LinkCodec::Jpeg { .. } => CodecKind::Jpeg,
        LinkCodec::Lossless => CodecKind::Lossless,
        LinkCodec::Hardware { .. } => CodecKind::Stream,
    }
}

/// Whether a receiver has stopped taking queued chunks (and should be dropped).
fn stalled(c: &Client, queued: u64) -> bool {
    queued > QUEUE_BUDGET
        || (queued > 0
            && clock_us().saturating_sub(c.progress.load(Ordering::Relaxed)) > STALL_TIMEOUT_US)
}

/// Queues one audio message for every receiver. Audio past its budget drops the oldest chunks; a
/// receiver that has been stuck for a second is disconnected.
fn broadcast_audio(clients: &Clients, stats: &SenderStats, body: Vec<u8>) {
    let body = Arc::new(body);
    let len = body.len() as u64;
    let mut cs = clients.lock();
    cs.retain(|c| {
        if stalled(c, c.queued.load(Ordering::Relaxed)) {
            log::warn!("Ferrous Link: a receiver stopped reading; disconnecting it");
            let _ = c.stream.shutdown(Shutdown::Both);
            return false;
        }
        let (chunks, bytes) = c.audio_q.lock().push(body.clone(), AUDIO_BUDGET);
        stats.audio_dropped.fetch_add(chunks, Ordering::Relaxed);
        c.queued.fetch_sub(bytes, Ordering::Relaxed);
        c.queued.fetch_add(len, Ordering::Relaxed);
        stats.bytes_sent.fetch_add(len, Ordering::Relaxed);
        !matches!(c.wake.try_send(()), Err(TrySendError::Disconnected(_)))
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
}

/// Sends a chunk of the hardware stream. Receivers that have just joined get
/// it only from a keyframe on, preceded by the stream's tables (`join`).
fn broadcast_stream(clients: &Clients, stats: &SenderStats, all: Vec<u8>, join: Option<Vec<u8>>) {
    let all = Arc::new(protocol::frame(kind::STREAM, &all));
    let join = join.map(|j| Arc::new(protocol::frame(kind::STREAM, &j)));
    let mut cs = clients.lock();
    cs.retain_mut(|c| {
        if stalled(c, c.queued.load(Ordering::Relaxed)) {
            log::warn!("Ferrous Link: a receiver stopped reading; disconnecting it");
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
        let len = body.len() as u64;
        let (chunks, bytes) = c.stream_q.lock().push(body.clone(), STREAM_BUDGET);
        stats.stream_dropped.fetch_add(chunks, Ordering::Relaxed);
        c.queued.fetch_sub(bytes, Ordering::Relaxed);
        c.queued.fetch_add(len, Ordering::Relaxed);
        stats.bytes_sent.fetch_add(len, Ordering::Relaxed);
        !matches!(c.wake.try_send(()), Err(TrySendError::Disconnected(_)))
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
}

/// The next message a writer should put on the wire: stream first, then audio, then the newest
/// waiting video frame.
fn next_ordered(
    stream_q: &Mutex<ClassQueue>,
    audio_q: &Mutex<ClassQueue>,
    video: &Mutex<std::collections::VecDeque<Arc<Vec<u8>>>>,
    queued: &AtomicU64,
) -> Option<Arc<Vec<u8>>> {
    for q in [stream_q, audio_q] {
        if let Some(body) = q.lock().pop() {
            queued.fetch_sub(body.len() as u64, Ordering::Relaxed);
            return Some(body);
        }
    }
    video.lock().pop_front()
}

/// Queues a video frame for every receiver (see [`VIDEO_QUEUE`]).
/// Returns true if any receiver needs a keyframe (lossless only).
fn broadcast_video(clients: &Clients, stats: &SenderStats, body: Vec<u8>, kind: Video) -> bool {
    let body = Arc::new(body);
    let len = body.len() as u64;
    let mut want_key = false;
    let mut cs = clients.lock();
    cs.retain_mut(|c| {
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

/// Sends every frame that is now contiguous in `pending`, starting at `next`.
fn send_ready(
    pending: &mut std::collections::BTreeMap<u64, (Vec<u8>, Video)>,
    next: &mut u64,
    clients: &Clients,
    stats: &SenderStats,
) {
    while let Some((body, kind)) = pending.remove(next) {
        *next += 1;
        if !body.is_empty() {
            broadcast_video(clients, stats, body, kind);
            stats.frames_sent.fetch_add(1, Ordering::Relaxed);
        }
    }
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
        // The PAKE runs per connection with fresh ephemeral secrets; the record keys are derived
        // from its session key, so a reused key (and nonce sequence) cannot happen.
        let pin = cfg.pin.clone();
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
            threads.push(thread::Builder::new().name("link-accept".into()).spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, addr)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            // Handshakes run off the accept thread: a peer that connects and goes quiet holds
                            // only its own (time-limited) handshake, not everyone else's. A cap keeps a flood
                            // of such peers from piling up threads.
                            if pending.fetch_add(1, Ordering::Relaxed) >= MAX_PENDING_HANDSHAKES {
                                pending.fetch_sub(1, Ordering::Relaxed);
                                continue;
                            }
                            let (hello, pin, clients, force_key, stats, in_thread, last_warned) =
                                (hello.clone(), pin.clone(), clients.clone(), force_key.clone(), stats.clone(), pending.clone(), last_warned.clone());
                            let spawned = thread::Builder::new().name("link-handshake".into()).spawn(move || {
                                let result = handshake(stream, &hello, &pin);
                                in_thread.fetch_sub(1, Ordering::Relaxed);
                                match result {
                                    Ok((stream, rx_cipher, tx_cipher)) => {
                                        log::info!("Ferrous Link: receiver {addr} connected");
                                        add_client(&clients, stream, rx_cipher, tx_cipher, stats);
                                        force_key.store(true, Ordering::Relaxed);
                                    }
                                    Err(e) => {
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

        // Encoder.
        let (frames_tx, frames_rx) = crossbeam_channel::bounded::<VideoFrame>(1);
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
                // Like obs-teleport (a goroutine per frame on every core): all cores but one, and room for a
                // short burst to queue instead of frames being skipped while every worker is busy.
                let workers = thread::available_parallelism()
                    .map_or(4, |n| n.get().saturating_sub(1))
                    .clamp(2, 8);
                let (job_tx, job_rx) =
                    crossbeam_channel::bounded::<(u64, u64, VideoFrame, u8)>(workers * 2);
                let (done_tx, done_rx) = crossbeam_channel::unbounded::<(u64, Vec<u8>, Video)>();
                let (w, h) = (cfg.width, cfg.height);
                for i in 0..workers {
                    let (job_rx, done_tx, wstats) =
                        (job_rx.clone(), done_tx.clone(), stats.clone());
                    threads.push(thread::Builder::new().name(format!("link-jpeg-{i}")).spawn(move || {
                        let mut enc = match codec::JpegEncoder::with_chroma(full_chroma) {
                            Ok(e) => e,
                            Err(e) => return log::error!("Ferrous Link: JPEG encoder: {e}"),
                        };
                        for (seq, ts, f, q) in job_rx {
                            // The GPU already made JPEG's YCbCr at this size (as OBS hands obs-teleport
                            // its I420): compress that, no BGRA involved.
                            let r = match f.nv12.as_ref() {
                                Some(yuv) if f.nv12_jfif && !full_chroma && (f.width, f.height) == (w, h) => {
                                    static ONCE: std::sync::Once = std::sync::Once::new();
                                    ONCE.call_once(|| log::info!("Ferrous Link: JPEG straight from the GPU's YCbCr (no BGRA read-back)"));
                                    wstats.frames_from_gpu_yuv.fetch_add(1, Ordering::Relaxed);
                                    enc.encode_jfif_nv12_link(w, h, yuv, q, ts)
                                }
                                _ if f.data.is_empty() => Err(anyhow::anyhow!("frame has no pixels")),
                                _ => enc.encode_link(&codec::scale(&f, w, h), q, ts),
                            };
                            match r {
                                // Already a complete message (kind byte included): no copy here.
                                Ok(body) => {
                                    let _ = done_tx.send((seq, body, Video::Independent));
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
                    let fps = cfg.fps.max(1);
                    threads.push(thread::Builder::new().name("link-order".into()).spawn(
                        move || {
                            // A slow worker must not hold newer pictures behind its one frame: wait
                            // at most a frame period for a missing sequence number, then skip it.
                            let period = Duration::from_micros(1_000_000 / u64::from(fps));
                            let max_pending = (workers * 2).max(4);
                            let mut pending = std::collections::BTreeMap::new();
                            let mut next = 0u64;
                            let mut missing_since: Option<Instant> = None;
                            loop {
                                match done_rx.recv_timeout(period) {
                                    Ok((seq, body, kind)) => {
                                        // Already skipped as missing: the slow worker's late
                                        // result is of no use now.
                                        if seq < next {
                                            continue;
                                        }
                                        pending.insert(seq, (body, kind));
                                    }
                                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                        if pending.is_empty() {
                                            continue;
                                        }
                                    }
                                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                                }
                                send_ready(&mut pending, &mut next, &clients, &stats);
                                if pending.is_empty() {
                                    missing_since = None;
                                    continue;
                                }
                                let gap = *missing_since.get_or_insert_with(Instant::now);
                                if gap.elapsed() >= period || pending.len() > max_pending {
                                    if let Some(&first) = pending.keys().next() {
                                        stats.frames_dropped.fetch_add(
                                            first.saturating_sub(next),
                                            Ordering::Relaxed,
                                        );
                                        next = first;
                                        missing_since = None;
                                        send_ready(&mut pending, &mut next, &clients, &stats);
                                    }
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
                        for (seq, f) in frames_rx.into_iter().enumerate() {
                            let (seq, ts) = (seq as u64, protocol::now_us());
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
                                // Blocks while every worker is busy; meanwhile new
                                // frames are skipped at push_frame (and counted).
                                if job_tx.send((seq, ts, f, q)).is_err() {
                                    break;
                                }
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
                        let mut enc = LosslessEncoder::default();
                        let mut last: Option<Arc<Vec<u8>>> = None;
                        for f in frames_rx {
                            let unchanged = last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &f.data));
                            if unchanged && !force_key.load(Ordering::Relaxed) {
                                // Unchanged picture: a repeat (which never displaces a
                                // pending delta, so the chain stays intact).
                                broadcast_video(
                                    &clients,
                                    &stats,
                                    protocol::frame(
                                        kind::REPEAT,
                                        &protocol::now_us().to_be_bytes(),
                                    ),
                                    Video::Repeat,
                                );
                                stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            last = Some(f.data.clone());
                            let f = codec::scale(&f, w, h);
                            let want = force_key.swap(false, Ordering::Relaxed);
                            let (payload, key) = enc.encode(&f, protocol::now_us(), want);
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
                            let mut conv: Option<ferrous_output::convert::Converter> = None;
                            let mut nv12 = Vec::new();
                            let mut last: Option<Arc<Vec<u8>>> = None;
                            for f in frames_rx {
                                // The GPU compositor may have converted it already.
                                if let Some(ready) = f.nv12.as_ref().filter(|n| {
                                    !f.nv12_jfif
                                        && (f.width, f.height) == (w, h)
                                        && n.len() == ferrous_output::convert::frame_bytes(w, h)
                                }) {
                                    if stdin.write_all(ready).is_err() {
                                        break;
                                    }
                                    last = None;
                                    nv12.clear();
                                    stats2.frames_sent.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                // An unchanged frame still has to be fed (the encoder
                                // runs at a constant rate), but needn't be converted.
                                if !last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &f.data))
                                    || nv12.is_empty()
                                {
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
                                    last = Some(f.data.clone());
                                }
                                if stdin.write_all(&nv12).is_err() {
                                    break;
                                }
                                stats2.frames_sent.fetch_add(1, Ordering::Relaxed);
                            }
                        },
                    )?);
                    Box::new(stdout)
                };
                let (clients, stats) = (clients.clone(), stats.clone());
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
                                    all.extend_from_slice(&protocol::now_us().to_be_bytes());
                                    for p in &packets {
                                        all.extend_from_slice(&p.0);
                                    }
                                    let join = join.map(|mut j| {
                                        let mut v = protocol::now_us().to_be_bytes().to_vec();
                                        v.append(&mut j);
                                        v
                                    });
                                    broadcast_stream(&clients, &stats, all, join);
                                }
                            }
                        }
                    },
                )?);
            }
        }

        // Bandwidth meter.
        {
            let (stats, stop) = (stats.clone(), stop.clone());
            threads.push(thread::spawn(move || {
                let mut last = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(1));
                    let now = stats.bytes_sent.load(Ordering::Relaxed);
                    stats
                        .kbps
                        .store(((now - last) * 8 / 1000) as u32, Ordering::Relaxed);
                    last = now;
                }
            }));
        }

        Ok(Self {
            port,
            stats,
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
        if let Err(TrySendError::Full(_)) = self.frames.try_send(frame.clone()) {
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
        broadcast_audio(
            &self.clients,
            &self.stats,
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

/// Receivers allowed to watch one Link. Each one costs memory and a share of the bandwidth, and
/// the encoder is shared, so a handful is plenty.
const MAX_CLIENTS: usize = 8;

fn add_client(
    clients: &Clients,
    stream: TcpStream,
    mut rx_cipher: Cipher,
    mut tx_cipher: Cipher,
    stats: Arc<SenderStats>,
) {
    if clients.lock().len() >= MAX_CLIENTS {
        log::warn!("Ferrous Link: already {MAX_CLIENTS} receivers; refusing another");
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    protocol::tune_socket(&stream);
    let (ctrl, ctrl_rx) = crossbeam_channel::unbounded::<Arc<Vec<u8>>>();
    let (wake, woken) = crossbeam_channel::bounded::<()>(1);
    let queued = Arc::new(AtomicU64::new(0));
    let video: Arc<Mutex<std::collections::VecDeque<Arc<Vec<u8>>>>> = Arc::default();
    let stream_q = Arc::new(Mutex::new(ClassQueue::default()));
    let audio_q = Arc::new(Mutex::new(ClassQueue::default()));
    let progress = Arc::new(AtomicU64::new(clock_us()));
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    {
        let (queued, video, wake_self, stream_q, audio_q, progress) = (
            queued.clone(),
            video.clone(),
            wake.clone(),
            stream_q.clone(),
            audio_q.clone(),
            progress.clone(),
        );
        thread::Builder::new()
            .name("link-send".into())
            .spawn(move || {
                let mut w = protocol::MessageWriter::new(writer);
                loop {
                    // Pongs go first (they keep the latency estimate alive); then queued stream and
                    // audio chunks; then the newest video frame, if one is waiting.
                    let body = crossbeam_channel::select! {
                        recv(ctrl_rx) -> m => match m {
                            Ok(b) => b,
                            Err(_) => break,
                        },
                        recv(woken) -> m => match m {
                            Ok(()) => {
                                let next = next_ordered(&stream_q, &audio_q, &video, &queued);
                                match next {
                                    Some(b) => {
                                        // More waiting: come back for it after this one.
                                        if !stream_q.lock().is_empty()
                                            || !audio_q.lock().is_empty()
                                            || !video.lock().is_empty()
                                        {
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
                    progress.store(clock_us(), Ordering::Relaxed);
                }
                let _ = w.into_inner().shutdown(Shutdown::Both);
            })
            .ok();
    }
    // Reader: answers pings so the receiver can measure latency. Its stack is tiny (a BufReader and
    // a few small messages), so don't reserve the default megabyte for one per receiver.
    let pong_tx = ctrl.clone();
    thread::Builder::new()
        .name("link-recv".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut r = BufReader::new(reader);
            while let Ok(raw) = protocol::read_raw(&mut r) {
                let Ok(body) = rx_cipher.open(raw) else { break };
                if body.first() == Some(&kind::PING) && body.len() >= 9 {
                    let mut p = body[1..9].to_vec();
                    p.extend_from_slice(&protocol::now_us().to_be_bytes());
                    let msg = Arc::new(protocol::frame(kind::PONG, &p));
                    if pong_tx.send(msg).is_err() {
                        break;
                    }
                }
            }
        })
        .ok();
    let mut cs = clients.lock();
    if cs.len() >= MAX_CLIENTS {
        log::warn!("Ferrous Link: already {MAX_CLIENTS} receivers; refusing another");
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    cs.push(Client {
        _ctrl: ctrl,
        stream_q,
        audio_q,
        queued,
        video,
        wake,
        progress,
        needs_key: false,
        stream_wait: true,
        stream,
    });
    stats.clients.store(cs.len() as u32, Ordering::Relaxed);
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn chunk(n: usize) -> Arc<Vec<u8>> {
        Arc::new(vec![0u8; n])
    }

    #[test]
    fn class_queue_drops_oldest_to_stay_within_budget() {
        let mut q = ClassQueue::default();
        assert_eq!(q.push(chunk(100), 250), (0, 0));
        assert_eq!(q.push(chunk(100), 250), (0, 0));
        let (chunks, bytes) = q.push(chunk(100), 250);
        assert_eq!(chunks, 1, "the oldest chunk is dropped");
        assert_eq!(bytes, 100);
        assert!(q.bytes <= 250);
        // The newest two remain, oldest first.
        assert_eq!(q.pop().map(|b| b.len()), Some(100));
        assert_eq!(q.pop().map(|b| b.len()), Some(100));
        assert!(q.pop().is_none());
        assert!(q.is_empty());
        assert_eq!(q.bytes, 0);
    }

    #[test]
    fn a_chunk_larger_than_the_budget_is_kept_alone() {
        let mut q = ClassQueue::default();
        assert_eq!(q.push(chunk(400), 100), (0, 0));
        assert_eq!(q.bytes, 400);
        assert_eq!(q.pop().map(|b| b.len()), Some(400));
    }

    #[test]
    fn audio_and_stream_budgets_are_small_but_roomy() {
        assert!((2 * 1024 * 1024..=4 * 1024 * 1024).contains(&STREAM_BUDGET));
        assert!((200 * 1024..=512 * 1024).contains(&AUDIO_BUDGET));
        const { assert!(QUEUE_BUDGET >= STREAM_BUDGET + AUDIO_BUDGET) };
    }
}
