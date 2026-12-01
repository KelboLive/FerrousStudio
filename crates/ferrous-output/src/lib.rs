//! Recording and streaming outputs.
//!
//! Each output is one FFmpeg process: composed BGRA frames go in on stdin,
//! mixed 48 kHz float audio goes in over a loopback TCP socket, and FFmpeg
//! scales, encodes and muxes to a file or a live ingest URL.

pub mod convert;
pub mod es_mux;
mod stats;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use ferrous_core::{
    AudioCodec, ConversionMode, EncoderSettings, RecordingFormat, VideoFrame, VideoSettings,
};
use ferrous_encode::{args, ffmpeg};
use parking_lot::Mutex;

pub use stats::OutputStats;

pub type AudioChunk = Arc<Vec<f32>>;

#[derive(Clone, Debug)]
pub enum Target {
    File {
        path: PathBuf,
        format: RecordingFormat,
    },
    Stream {
        url: String,
    },
    /// Rolling MPEG-TS segments in `dir`, `segment_secs` long, `count` kept.
    Replay {
        dir: PathBuf,
        segment_secs: u32,
        count: u32,
    },
}

impl Target {
    /// A live target sends to a remote ingest: buffering media there turns a stall into
    /// permanent delay instead of a skipped frame.
    pub fn is_live(&self) -> bool {
        matches!(self, Target::Stream { .. })
    }
}

#[derive(Clone, Debug)]
pub struct OutputConfig {
    pub ffmpeg: PathBuf,
    pub target: Target,
    pub video: VideoSettings,
    pub encoder: EncoderSettings,
    pub audio_codec: AudioCodec,
    pub audio_bitrate_kbps: u32,
    /// Mixer tracks (0-based) to include, one audio stream each. Empty = track 1.
    pub audio_tracks: Vec<usize>,
}

impl OutputConfig {
    pub fn tracks(&self) -> Vec<usize> {
        if self.audio_tracks.is_empty() {
            vec![0]
        } else {
            self.audio_tracks.clone()
        }
    }
}

/// Track indices set in a bitmask (bit 0 = track 1).
pub fn tracks_from_mask(mask: u32) -> Vec<usize> {
    (0..6).filter(|t| mask & (1 << t) != 0).collect()
}

/// Picks the container for a live URL.
pub fn stream_muxer(url: &str) -> &'static str {
    let u = url.to_ascii_lowercase();
    if u.starts_with("srt://") || u.starts_with("udp://") {
        "mpegts"
    } else if u.starts_with("http://") || u.starts_with("https://") {
        "whip"
    } else {
        "flv"
    }
}

/// Joins a server and stream key the way services expect.
pub fn stream_url(server: &str, key: &str) -> String {
    let server = server.trim();
    let key = key.trim();
    if key.is_empty() {
        server.to_string()
    } else if server.to_ascii_lowercase().starts_with("srt://") {
        let sep = if server.contains('?') { '&' } else { '?' };
        format!("{server}{sep}streamid={key}")
    } else {
        format!("{}/{}", server.trim_end_matches('/'), key)
    }
}

pub fn recording_path(folder: &Path, filename_format: &str, format: RecordingFormat) -> PathBuf {
    let stem = recording_stem(filename_format);
    let mut path = folder.join(format!("{stem}.{}", format.extension()));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{stem} ({n}).{}", format.extension()));
        n += 1;
    }
    path
}

/// The file name (no extension) for a recording: the user's date/time pattern, made safe. A pattern chrono
/// can't format falls back to the default, and anything that would leave the recording folder
/// (separators, `..`, characters Windows forbids, reserved device names) is replaced.
pub fn recording_stem(filename_format: &str) -> String {
    use chrono::format::{Item, StrftimeItems};
    const DEFAULT: &str = "%Y-%m-%d %H-%M-%S";
    let items: Vec<Item> = StrftimeItems::new(filename_format).collect();
    let valid = !items.is_empty() && !items.iter().any(|i| matches!(i, Item::Error));
    let fmt = if valid { filename_format } else { DEFAULT };
    let raw = chrono::Local::now().format(fmt).to_string();
    let mut stem: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    while stem.contains("..") {
        stem = stem.replace("..", ".");
    }
    let stem = stem
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_string();
    let upper = stem.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    let reserved = matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit());
    if stem.is_empty() || reserved {
        return chrono::Local::now().format(DEFAULT).to_string();
    }
    stem
}

/// YUV layout an encoder takes: NV12 for hardware, I420 for software.
pub fn encoder_layout(es: &ferrous_core::EncoderSettings) -> convert::YuvLayout {
    use convert::YuvLayout as L;
    match args::encoder_pix_fmt(&es.encoder) {
        "nv12" => L::Nv12,
        _ => L::I420,
    }
}

/// Set by the engine while the GPU compositor is in use: it can then
/// deliver NV12 itself, which makes converting in Ferrous the cheap choice.
static GPU_NV12: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_gpu_nv12(on: bool) {
    GPU_NV12.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// [`resolved_conversion`] for these settings: Ferrous also wins on "Auto"
/// when the GPU hands over finished NV12 (no CPU work left to save by letting
/// FFmpeg do it), whichever encoder reads the pipe.
pub fn effective_conversion(v: &VideoSettings) -> ConversionMode {
    match resolved_conversion(v) {
        ConversionMode::Ffmpeg
            if v.conversion == ConversionMode::Auto
                && GPU_NV12.load(std::sync::atomic::Ordering::Relaxed)
                && gpu_nv12_applies(v) =>
        {
            ConversionMode::Ferrous
        }
        m => m,
    }
}

/// Where conversion happens for these settings on this machine.
pub fn resolved_conversion(v: &VideoSettings) -> ConversionMode {
    match v.conversion {
        ConversionMode::Auto => {
            let cores = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let bgra_rate = v.base_width as u64 * v.base_height as u64 * v.fps as u64;
            if bgra_rate > 1920 * 1080 * 60 || cores >= 8 {
                ConversionMode::Ferrous
            } else {
                ConversionMode::Ffmpeg
            }
        }
        m => m,
    }
}

/// Whether the GPU compositor can hand this encoder its input directly: NV12 at the encoder's input
/// size, converted in Ferrous. The size may differ from the canvas: the compositor scales to it in
/// the same GPU pass (see `GpuCompositor::set_nv12_size`), and the output takes the picture only when
/// the frame carries NV12 of exactly `encoder_input_size` (see [`convert::Converter::ready_made`]).
///
/// Every encoder takes NV12, not just the hardware ones: hardware encoders read it as it is, and a
/// software encoder (libx264/x265, SVT-AV1, ...) gets `format=yuv420p` in front of FFmpeg, which only
/// splits the interleaved chroma planes — no colour work. So the pipe carries 1.5 bytes a pixel
/// instead of BGRA's 4 even when the encoder is on the CPU. If another consumer wants a different
/// geometry the engine falls back to a BGRA read-back and the CPU conversion for that one.
pub fn gpu_nv12_applies(v: &VideoSettings) -> bool {
    v.renderer != ferrous_core::RendererMode::Cpu
        && v.conversion != ConversionMode::Ffmpeg
        && v.base_width.is_multiple_of(2)
        && v.base_height.is_multiple_of(2)
}

/// The pixel layout the output's pipe carries: the GPU's NV12 when the compositor can make it (see
/// [`gpu_nv12_applies`]), otherwise the encoder's own layout converted on the CPU. The converter and
/// the FFmpeg input arguments both use this, so a CPU fallback produces exactly the bytes the pipe
/// promises.
fn pipe_layout(v: &VideoSettings, es: &ferrous_core::EncoderSettings) -> convert::YuvLayout {
    if gpu_nv12_applies(v) {
        convert::YuvLayout::Nv12
    } else {
        encoder_layout(es)
    }
}

/// Size of the frames Ferrous converts for the encoder (4:2:0 needs even sizes).
pub fn encoder_input_size(v: &VideoSettings) -> (u32, u32) {
    ((v.output_width & !1).max(2), (v.output_height & !1).max(2))
}

/// 0 = not probed (assume supported), 1 = FFmpeg accepts `-thread_queue_size` on inputs, 2 = it doesn't.
static INPUT_QUEUE_OPT: AtomicU8 = AtomicU8::new(0);

/// Newer FFmpeg builds made `-thread_queue_size` a muxer (output) option and refuse it in front of an
/// input ("Error opening input files: Invalid argument"). Asks the given FFmpeg once and remembers.
fn probe_input_queue_option(ffmpeg: &std::path::Path) {
    if INPUT_QUEUE_OPT.load(Ordering::Relaxed) != 0 {
        return;
    }
    let ok = ffmpeg::command(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-thread_queue_size",
            "8",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=16x16:d=0.04",
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        // If FFmpeg can't even be probed, keep the old behaviour; launching it reports the real problem.
        .unwrap_or(true);
    INPUT_QUEUE_OPT.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
    if !ok {
        log::info!("this FFmpeg does not accept -thread_queue_size on inputs; leaving it out");
    }
}

/// Frames of read-ahead in front of a live FFmpeg input. 1024 raw frames is 17 s at 60 fps, so
/// any hiccup came back as a permanently late stream; a few frames keep it at the live edge.
const INPUT_QUEUE_LIVE: &[&str] = &["-thread_queue_size", "32"];
/// Files and replay segments get the large queue: it only adds throughput there, not latency.
const INPUT_QUEUE_FILE: &[&str] = &["-thread_queue_size", "1024"];

/// Packets FFmpeg may buffer in the muxer before it starts dropping (packets, not frames).
const MAX_MUXING_QUEUE_LIVE: &str = "256";
const MAX_MUXING_QUEUE_FILE: &str = "4096";

/// The read-ahead for an input: live streams must not buffer, files and replay may.
fn input_queue(live: bool) -> &'static [&'static str] {
    if live {
        INPUT_QUEUE_LIVE
    } else {
        INPUT_QUEUE_FILE
    }
}

fn tqs(live: bool) -> &'static [&'static str] {
    if INPUT_QUEUE_OPT.load(Ordering::Relaxed) == 2 {
        &[]
    } else {
        input_queue(live)
    }
}

/// Full FFmpeg argument list (without the program name).
pub fn build_args(cfg: &OutputConfig, audio_ports: &[u16]) -> Vec<String> {
    build_args_for(cfg, audio_ports, None)
}

/// [`build_args`]; with `encoded` (an FFmpeg input format: `h264`, `hevc` or `obu` for AV1), the
/// video arrives already compressed by Ferrous's own GPU encoder and FFmpeg only muxes it
/// (`-c:v copy`), the way OBS hands its encoder output to the muxer.
pub fn build_args_for(
    cfg: &OutputConfig,
    audio_ports: &[u16],
    encoded: Option<&str>,
) -> Vec<String> {
    let v = &cfg.video;
    let live = cfg.target.is_live();
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    push(&[
        "-hide_banner",
        "-loglevel",
        "warning",
        "-stats",
        "-stats_period",
        "1",
        "-nostdin",
        "-y",
    ]);
    let hw = if encoded.is_some() {
        None
    } else {
        args::hw_upload(&cfg.encoder.encoder)
    };
    if let Some((global, _)) = &hw {
        a.extend(global.iter().cloned());
    }
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    // Input 0: raw frames, either the BGRA canvas or, converted by Ferrous,
    // YUV at the output size.
    let fps = v.fps.to_string();
    let converted = effective_conversion(v) == ConversionMode::Ferrous;
    if let Some(fmt) = encoded {
        // The frames arrive wrapped in a small container that carries their exact timestamps
        // (see `es_mux`); a bare stream has none, and newer FFmpeg then starves the audio input.
        let container =
            es_mux::EsKind::from_format(fmt).map_or("mpegts", es_mux::EsKind::ffmpeg_format);
        push(&[tqs(live), &["-f", container, "-i", "pipe:0"]].concat());
    } else if converted {
        let (w, h) = encoder_input_size(v);
        let size = format!("{w}x{h}");
        let layout = pipe_layout(v, &cfg.encoder);
        push(
            &[
                tqs(live),
                &["-f", "rawvideo", "-pix_fmt", layout.ffmpeg_pix_fmt()],
            ]
            .concat(),
        );
        push(&[
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ]);
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    } else {
        let size = format!("{}x{}", v.base_width, v.base_height);
        push(&[tqs(live), &["-f", "rawvideo", "-pix_fmt", "bgra"]].concat());
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    }
    // Inputs 1..: one mixed audio track each.
    for port in audio_ports {
        let audio_url = format!("tcp://127.0.0.1:{port}?listen=1");
        push(
            &[
                tqs(live),
                &["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", &audio_url],
            ]
            .concat(),
        );
    }
    push(&["-map", "0:v"]);
    for i in 0..audio_ports.len() {
        push(&["-map", &format!("{}:a", i + 1)]);
    }
    // The mixer owns the audio clock and may drop a 10 ms chunk if an output stalls. Let
    // libavfilter reconcile every audio stream with the muxer's clock so a hiccup becomes a
    // sample-level insert/drop at the point it happened, not a permanent A/V offset.
    for i in 0..audio_ports.len() {
        let opt = format!("-filter:a:{i}");
        push(&[opt.as_str(), "aresample=async=1:first_pts=0"]);
    }

    let upload = hw.as_ref().map(|(_, f)| *f);
    if encoded.is_some() {
        push(&["-c:v", "copy"]);
    } else if converted {
        match (upload, pipe_layout(v, &cfg.encoder)) {
            (Some(f), _) => push(&["-vf", f]),
            // NV12 in, planar out: FFmpeg's `format` only deinterleaves the chroma planes, no colour
            // work. Software encoders take the GPU's conversion this way (x264/x265/SVT-AV1 et al.
            // would otherwise be fed a 4-byte-a-pixel BGRA canvas).
            (None, convert::YuvLayout::Nv12)
                if encoder_layout(&cfg.encoder) != convert::YuvLayout::Nv12 =>
            {
                let planar = encoder_layout(&cfg.encoder).ffmpeg_pix_fmt();
                push(&["-vf", &format!("format={planar}")]);
            }
            (None, _) => {}
        }
    } else {
        let downscale = v.output_width < v.base_width || v.output_height < v.base_height;
        let mut vf = format!(
            "scale={}:{}:flags={}:out_color_matrix=bt709:out_range=tv,format={}",
            v.output_width,
            v.output_height,
            if downscale { "lanczos" } else { "bicubic" },
            args::encoder_pix_fmt(&cfg.encoder.encoder)
        );
        if let Some(f) = upload {
            vf.push(',');
            vf.push_str(f);
        }
        push(&["-vf", &vf]);
    }
    if encoded.is_none() {
        push(&["-fps_mode", "cfr"]);
        a.extend(args::video_args(&cfg.encoder, v.fps, live));
    }

    match &cfg.target {
        Target::File { path, format } => {
            a.extend(args::audio_args(cfg.audio_codec, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            push(&["-max_muxing_queue_size", MAX_MUXING_QUEUE_FILE]);
            match format {
                RecordingFormat::Mp4 | RecordingFormat::Mov => push(&["-movflags", "+faststart"]),
                RecordingFormat::FragmentedMp4 => {
                    push(&["-movflags", "+frag_keyframe+empty_moov+default_base_moof"])
                }
                _ => {}
            }
            for (i, t) in cfg.tracks().iter().enumerate() {
                push(&[
                    &format!("-metadata:s:a:{i}"),
                    &format!("title=Track {}", t + 1),
                ]);
            }
            push(&["-f", format.ffmpeg_muxer()]);
            a.push(path.to_string_lossy().into_owned());
        }
        Target::Replay {
            dir,
            segment_secs,
            count,
        } => {
            a.extend(args::audio_args(AudioCodec::Aac, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            // Keyframe on every segment boundary so clips can start anywhere.
            // (A GPU-encoded stream already has a keyframe at every segment boundary.)
            if encoded.is_none() {
                let kf = format!("expr:gte(t,n_forced*{segment_secs})");
                push(&["-force_key_frames", &kf]);
            }
            push(&["-max_muxing_queue_size", MAX_MUXING_QUEUE_FILE]);
            push(&["-f", "segment", "-segment_time", &segment_secs.to_string()]);
            // Timestamps run on across segments (no reset): saving joins the segments end to end, and
            // per-segment timestamps left a ~50 ms hole at every 2 s boundary (a visible hitch).
            push(&[
                "-segment_wrap",
                &count.to_string(),
                "-segment_format",
                "mpegts",
            ]);
            a.push(dir.join("seg%03d.ts").to_string_lossy().into_owned());
        }
        Target::Stream { url } => {
            let mux = stream_muxer(url);
            // Live protocols: FLV/RTMP needs AAC, WebRTC (WHIP) needs Opus.
            let codec = if mux == "whip" {
                AudioCodec::Opus
            } else {
                AudioCodec::Aac
            };
            a.extend(args::audio_args(codec, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            // A live muxer only needs to ride out a short hiccup: a deep queue is stream delay.
            push(&["-max_muxing_queue_size", MAX_MUXING_QUEUE_LIVE]);
            if mux == "flv" {
                push(&["-flvflags", "no_duration_filesize"]);
            }
            push(&["-f", mux, url]);
        }
    }
    a
}

/// Writes interleaved f32 samples to FFmpeg's `f32le` input as one little-endian byte slice.
///
/// The old per-sample `to_le_bytes` loop paid a bounds-checked 4-byte copy for every sample on
/// every 10 ms chunk. On a little-endian target the in-memory representation already is what
/// `f32le` wants, so the whole chunk goes to the socket in a single write.
#[cfg(target_endian = "little")]
fn write_audio(sock: &mut TcpStream, samples: &[f32]) -> std::io::Result<()> {
    // SAFETY: f32 is 4 bytes with no padding and every bit pattern is a valid f32, so the
    // reborrow as bytes is in bounds and aligned no more strictly than the original slice.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            samples.as_ptr().cast::<u8>(),
            std::mem::size_of_val(samples),
        )
    };
    sock.write_all(bytes)
}

#[cfg(not(target_endian = "little"))]
fn write_audio(sock: &mut TcpStream, samples: &[f32]) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(std::mem::size_of_val(samples));
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    sock.write_all(&bytes)
}

/// Audio kept while FFmpeg opens the input: 20 chunks = 200 ms of lead.
const EARLY_MAX_CHUNKS: usize = 20;

/// How long Stop waits for FFmpeg to finish writing before killing it.
#[cfg(not(test))]
const STOP_GRACE: Duration = Duration::from_secs(15);
#[cfg(test)]
const STOP_GRACE: Duration = Duration::from_millis(1500);

/// Most frames the video writer replays after the encoder was backed up. Each skipped frame is
/// owed one write, but replaying a long stall would send a burst of stale pictures; past this cap
/// the extra debts are dropped and video jumps to the live edge.
const MAX_OWED_FRAMES: u64 = 12;

/// A loopback write to FFmpeg should never take this long. If it does, FFmpeg has stopped
/// consuming audio and the track should end rather than pin its thread forever.
const AUDIO_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long saving a replay may take before FFmpeg is killed.
const REPLAY_SAVE_TIMEOUT: Duration = Duration::from_secs(60);

/// What the output's video thread writes to FFmpeg.
enum VideoIn {
    Frame(VideoFrame),
    /// Compressed video from Ferrous's own encoder.
    Packet(EncodedFrame),
}

/// One compressed frame from Ferrous's own encoder, in decode order (see [`es_mux::EsMux::frame`]).
///
/// `data` is shared between every sink of a [`PacketHub`], so an encoder's packet is copied once.
#[derive(Clone, Debug)]
pub struct EncodedFrame {
    pub data: Arc<[u8]>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
}

/// Hands compressed video to an output started with [`Output::start_encoded`]. Cheap to clone.
#[derive(Clone)]
pub struct PacketSink {
    tx: Sender<VideoIn>,
    stats: Arc<OutputStats>,
    /// Set when the output is stopping: the sink then refuses packets, and the video thread ends
    /// (closing FFmpeg's input) even though this sink still holds a sender.
    closed: Arc<AtomicBool>,
    /// How long the encoder may block on a full queue before the output is treated as stalled.
    timeout: Duration,
}

/// The result of a non-blocking [`PacketSink::try_send`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Queued for the output.
    Accepted,
    /// The output is behind; the caller must drop this packet and resume at a keyframe.
    Full,
    /// The output has stopped.
    Closed,
}

impl PacketSink {
    /// Queues one compressed frame. Blocks briefly if FFmpeg is behind (the encoder must not lose
    /// packets: every later frame depends on the earlier ones). False once the output has stopped.
    pub fn send(&self, packet: EncodedFrame) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        match self.tx.send_timeout(VideoIn::Packet(packet), self.timeout) {
            Ok(()) => true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => {
                self.stats.fail("FFmpeg stopped accepting video");
                false
            }
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
        }
    }

    /// Queues one compressed frame without waiting. A full queue means the output is behind; the
    /// caller (a shared encoder's sink) drops the rest of the GOP rather than stalling the encoder
    /// and every other output fed by it.
    pub fn try_send(&self, packet: EncodedFrame) -> Offer {
        if self.closed.load(Ordering::Relaxed) {
            return Offer::Closed;
        }
        match self.tx.try_send(VideoIn::Packet(packet)) {
            Ok(()) => Offer::Accepted,
            Err(TrySendError::Full(_)) => Offer::Full,
            Err(TrySendError::Disconnected(_)) => Offer::Closed,
        }
    }

    /// Whether the output has begun stopping, so a shared encoder can drop this subscriber.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

/// A subscriber's handle to a [`PacketHub`]. Dropping it detaches the subscriber (the encoder keeps
/// running while any other subscriber remains, and stops when the last one leaves).
pub struct HubLease {
    hub: std::sync::Weak<PacketHub>,
    id: u64,
}

impl Drop for HubLease {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.unsubscribe(self.id);
        }
    }
}

impl std::fmt::Debug for HubLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubLease").field("id", &self.id).finish()
    }
}

/// Fans one encoder's compressed packets out to several sinks.
///
/// The encoder thread calls [`publish`](PacketHub::publish) and must never block: each subscriber
/// has its own bounded queue and delivery thread, so a slow (or dead) output cannot stall the
/// others. Packets are copied once (`Arc<[u8]>`) and every subscriber gets the same bytes.
///
/// A subscriber starts on a keyframe and at its own zero PTS, which is what lets an output (or a
/// replay) join an encoder that has been running for a while without seeing timestamps jump. A
/// subscriber that falls a whole queue behind resumes at the next keyframe, never mid-GOP.
pub struct PacketHub {
    inner: Mutex<HubInner>,
}

struct HubInner {
    subs: Vec<HubSub>,
    next_id: u64,
}

struct HubSub {
    id: u64,
    tx: Sender<EncodedFrame>,
    alive: Arc<AtomicBool>,
    need_keyframe: bool,
    base_pts: Option<u64>,
    skipped: Arc<AtomicU64>,
}

impl PacketHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(HubInner {
                subs: Vec::new(),
                next_id: 1,
            }),
        })
    }

    /// Subscribes `sink` (called on its own thread, never on the encoder thread). `queue` bounds
    /// how many packets it may fall behind before being skipped to the next keyframe.
    pub fn subscribe<S>(self: &Arc<Self>, queue: usize, mut sink: S) -> HubLease
    where
        S: FnMut(EncodedFrame) -> bool + Send + 'static,
    {
        let (tx, rx) = bounded(queue.max(1));
        let alive = Arc::new(AtomicBool::new(true));
        let thread_alive = alive.clone();
        let spawned = thread::Builder::new()
            .name("hub-sink".into())
            .spawn(move || {
                while let Ok(frame) = rx.recv() {
                    if !sink(frame) {
                        break;
                    }
                }
                thread_alive.store(false, Ordering::Relaxed);
            });
        let id = {
            let mut inner = self.inner.lock();
            let id = inner.next_id;
            inner.next_id += 1;
            inner.subs.push(HubSub {
                id,
                tx,
                alive,
                need_keyframe: true,
                base_pts: None,
                skipped: Arc::new(AtomicU64::new(0)),
            });
            id
        };
        if spawned.is_err() {
            // Without a delivery thread the queue would never drain: detach it.
            self.unsubscribe(id);
        }
        HubLease {
            hub: Arc::downgrade(self),
            id,
        }
    }

    /// Delivers one packet to every live subscriber. Returns false when nobody is left, which is
    /// the signal for the encoder to stop.
    pub fn publish(&self, frame: EncodedFrame) -> bool {
        let mut inner = self.inner.lock();
        if inner.subs.is_empty() {
            return false;
        }
        for sub in &mut inner.subs {
            if !sub.alive.load(Ordering::Relaxed) {
                continue;
            }
            if sub.need_keyframe {
                if !frame.keyframe {
                    sub.skipped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                sub.need_keyframe = false;
                sub.base_pts = Some(frame.pts);
            }
            let base = sub.base_pts.unwrap_or(frame.pts);
            let out = EncodedFrame {
                data: frame.data.clone(),
                pts: frame.pts.saturating_sub(base),
                dts: frame.dts - base as i64,
                keyframe: frame.keyframe,
            };
            match sub.tx.try_send(out) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    // Drop the rest of the GOP: forwarding a P-frame whose references were
                    // skipped would corrupt everything after it. The next keyframe resumes.
                    sub.need_keyframe = true;
                    sub.skipped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {
                    sub.alive.store(false, Ordering::Relaxed);
                }
            }
        }
        inner.subs.retain(|s| s.alive.load(Ordering::Relaxed));
        !inner.subs.is_empty()
    }

    /// Detaches one subscriber (idempotent; dropping its [`HubLease`] does this).
    pub fn unsubscribe(&self, id: u64) {
        let mut inner = self.inner.lock();
        if let Some(i) = inner.subs.iter().position(|s| s.id == id) {
            inner.subs.remove(i); // dropping the sender ends its delivery thread
        }
    }

    /// Whether any subscriber is still attached (callers use this to stop joining dead encoders).
    pub fn has_live_subscribers(&self) -> bool {
        let mut inner = self.inner.lock();
        inner.subs.retain(|s| s.alive.load(Ordering::Relaxed));
        !inner.subs.is_empty()
    }

    pub fn subscriber_count(&self) -> usize {
        let mut inner = self.inner.lock();
        inner.subs.retain(|s| s.alive.load(Ordering::Relaxed));
        inner.subs.len()
    }

    /// Packets skipped for one subscriber so far (a slow output or the wait for a join keyframe).
    pub fn skipped(&self, lease: &HubLease) -> u64 {
        let inner = self.inner.lock();
        inner
            .subs
            .iter()
            .find(|s| s.id == lease.id)
            .map_or(0, |s| s.skipped.load(Ordering::Relaxed))
    }
}

/// A running output. Dropping it stops it cleanly.
pub struct Output {
    video_tx: Option<Sender<VideoIn>>,
    /// Video comes as compressed packets (raw frames must never be mixed in).
    encoded: bool,
    /// See [`PacketSink`].
    video_closed: Arc<AtomicBool>,
    /// Takes the GPU compositor's NV12 as it is, so frames don't need their BGRA read back.
    nv12_input: bool,
    /// The encoder's input size when [`Self::nv12_input`]: the NV12 the compositor must make (it may
    /// be a scaled conversion of the canvas).
    nv12_size: (u32, u32),
    owed_frames: Arc<AtomicU64>,
    pub stats: Arc<OutputStats>,
    child: Arc<Mutex<Child>>,
    audio_stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    /// Run exactly once when this output stops (a shared encoder's subscription lease lives here).
    stop_hooks: Vec<Box<dyn FnOnce() + Send>>,
    pub target: Target,
    started: Instant,
}

impl Output {
    /// `audio` holds one receiver per entry in `cfg.tracks()`.
    pub fn start(cfg: OutputConfig, audio: Vec<Receiver<AudioChunk>>) -> anyhow::Result<Self> {
        Self::start_with(cfg, audio, None)
    }

    /// An output whose video is compressed by Ferrous itself (`format`: `h264`, `hevc` or `obu`);
    /// feed it through the returned sink. FFmpeg only muxes and sends.
    pub fn start_encoded(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        format: &str,
    ) -> anyhow::Result<(Self, PacketSink)> {
        let live = cfg.target.is_live();
        let out = Self::start_with(cfg, audio, Some(format))?;
        let tx = out
            .video_tx
            .clone()
            .ok_or_else(|| anyhow::anyhow!("output has no video input"))?;
        let sink = PacketSink {
            tx,
            stats: out.stats.clone(),
            closed: out.video_closed.clone(),
            timeout: if live {
                Duration::from_millis(750)
            } else {
                Duration::from_secs(2)
            },
        };
        Ok((out, sink))
    }

    fn start_with(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        encoded: Option<&str>,
    ) -> anyhow::Result<Self> {
        let mut ports = Vec::new();
        for _ in 0..audio.len() {
            let l = TcpListener::bind("127.0.0.1:0")?;
            ports.push(l.local_addr()?.port());
        }
        probe_input_queue_option(&cfg.ffmpeg);
        let argv = build_args_for(&cfg, &ports, encoded);
        log::info!("ffmpeg {}", redact(&argv).join(" "));

        let mut child = ffmpeg::command(&cfg.ffmpeg)
            .args(&argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                anyhow::anyhow!("couldn't launch FFmpeg ({}): {e}", cfg.ffmpeg.display())
            })?;
        let mut stdin = child.stdin.take().expect("stdin piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let child = Arc::new(Mutex::new(child));

        let stats = Arc::new(OutputStats::default());
        stats.set_secrets(secrets_in(&argv));
        stats.running.store(true, Ordering::Relaxed);
        let owed = Arc::new(AtomicU64::new(0));
        let audio_stop = Arc::new(AtomicBool::new(false));
        let frame_bytes = cfg.video.base_width as usize * cfg.video.base_height as usize * 4;
        let converter = (effective_conversion(&cfg.video) == ConversionMode::Ferrous).then(|| {
            convert::Converter::new(
                (cfg.video.base_width, cfg.video.base_height),
                encoder_input_size(&cfg.video),
                pipe_layout(&cfg.video, &cfg.encoder),
            )
        });
        // A few frames of buffer; more just adds latency and memory.
        // Compressed live streams get a small queue: a multi-second backlog makes the stream
        // permanently late after any muxer/network hiccup. Files and replay segments can buffer more.
        let live = cfg.target.is_live();
        let (video_tx, video_rx) = crossbeam_channel::bounded::<VideoIn>(if encoded.is_some() {
            if live {
                16
            } else {
                240
            }
        } else {
            8
        });
        let mut es = encoded
            .and_then(es_mux::EsKind::from_format)
            .map(|k| es_mux::EsMux::new(k, cfg.video.fps, encoder_input_size(&cfg.video)));
        let mut es_buf = Vec::new();
        let video_closed = Arc::new(AtomicBool::new(false));
        let closed = video_closed.clone();

        let video_thread = {
            let (stats, owed) = (stats.clone(), owed.clone());
            thread::Builder::new().name("output-video".into()).spawn(move || {
                let mut yuv = Vec::new();
                let mut converted: Option<Arc<Vec<u8>>> = None;
                loop {
                    // Ends when every sender is gone, or when the output is stopping and nothing is
                    // queued (a GPU encoder's sink may still hold a sender at that point).
                    let input = match video_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(i) => i,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            if closed.load(Ordering::Relaxed) {
                                break;
                            }
                            continue;
                        }
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    };
                    let frame = match input {
                        VideoIn::Packet(p) => {
                            es_buf.clear();
                            match es.as_mut() {
                                Some(m) => m.frame(&p.data, p.pts, p.dts, p.keyframe, &mut es_buf),
                                None => es_buf.extend_from_slice(&p.data),
                            }
                            if stdin.write_all(&es_buf).is_err() {
                                stats.fail("FFmpeg stopped accepting video");
                                break;
                            }
                            stats.frames_written.fetch_add(1, Ordering::Relaxed);
                            stats.bytes_piped.fetch_add(p.data.len() as u64, Ordering::Relaxed);
                            continue;
                        }
                        VideoIn::Frame(f) => f,
                    };
                    // The GPU's NV12 needs no BGRA (the compositor may not have read any back).
                    let ready = converter.as_ref().and_then(|c| c.ready_made(&frame));
                    if ready.is_none() && frame.byte_len() != frame_bytes {
                        // The first frame or two after an output starts can come from a GPU read-back
                        // that was requested before this output existed (only the preview wanted it,
                        // so it has no full picture). Nothing to write; the next frame has one.
                        if frame.byte_len() == 0 {
                            log::debug!("output: skipped a frame without a picture (output just started)");
                        } else {
                            log::error!("frame size mismatch: {frame:?}");
                        }
                        continue;
                    }
                    let bytes: &[u8] = match (&converter, ready) {
                        (_, Some(r)) => r,
                        (Some(c), None) => {
                            // A static scene hands over the same buffer each
                            // tick; its YUV from last time is still valid.
                            if !converted.as_ref().is_some_and(|p| Arc::ptr_eq(p, &frame.data)) {
                                c.convert(&frame.data, &mut yuv);
                                converted = Some(frame.data.clone());
                            }
                            &yuv
                        }
                        (None, None) => &frame.data,
                    };
                    if stdin.write_all(bytes).is_err() {
                        stats.fail("FFmpeg stopped accepting video");
                        break;
                    }
                    stats.frames_written.fetch_add(1, Ordering::Relaxed);
                    stats.bytes_piped.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    // Repay frames skipped while the encoder was backed up, so
                    // video duration keeps tracking wall-clock (and audio). `owed` is capped, so a
                    // long stall cannot turn into a burst of stale pictures.
                    while video_rx.is_empty() && owed.load(Ordering::Relaxed) > 0 {
                        owed.fetch_sub(1, Ordering::Relaxed);
                        if stdin.write_all(bytes).is_err() {
                            stats.fail("FFmpeg stopped accepting video");
                            return; // dropping `stdin` closes the pipe -> FFmpeg finalises
                        }
                    }
                }
                drop(stdin); // EOF -> FFmpeg finalises the file
            })?
        };

        // One writer per track: FFmpeg probes input N (reading data) before it
        // listens on input N+1, so tracks must connect and send independently.
        let mut audio_threads = Vec::new();
        for (port, rx) in ports.iter().copied().zip(audio) {
            let (stop, stats) = (audio_stop.clone(), stats.clone());
            audio_threads.push(thread::Builder::new().name("output-audio".into()).spawn(
                move || {
                    let deadline = Instant::now() + Duration::from_secs(15);
                    // FFmpeg opens this input only after it has read the start of the video, which can take
                    // seconds. Keep a short lead so sound starts with the first picture, but cap it: banking
                    // seconds of audio only to flush it later is extra latency, not sync.
                    let mut early: VecDeque<AudioChunk> = VecDeque::with_capacity(EARLY_MAX_CHUNKS);
                    let mut sock = loop {
                        while let Ok(chunk) = rx.try_recv() {
                            if early.len() == EARLY_MAX_CHUNKS {
                                early.pop_front();
                            }
                            early.push_back(chunk);
                        }
                        match TcpStream::connect(("127.0.0.1", port)) {
                            Ok(s) => break s,
                            Err(_)
                                if Instant::now() < deadline && !stop.load(Ordering::Relaxed) =>
                            {
                                thread::sleep(Duration::from_millis(20))
                            }
                            Err(e) => {
                                if !stop.load(Ordering::Relaxed) {
                                    stats.fail(&format!("FFmpeg audio input never opened: {e}"));
                                }
                                return;
                            }
                        }
                    };
                    let _ = sock.set_nodelay(true);
                    // A stalled FFmpeg must not pin this thread (and its chunks) forever.
                    let _ = sock.set_write_timeout(Some(AUDIO_WRITE_TIMEOUT));
                    for chunk in early.drain(..) {
                        if write_audio(&mut sock, &chunk).is_err() {
                            if !stop.load(Ordering::Relaxed) {
                                stats.fail("FFmpeg stopped accepting audio");
                            }
                            return;
                        }
                    }
                    while !stop.load(Ordering::Relaxed) {
                        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) else {
                            continue;
                        };
                        if write_audio(&mut sock, &chunk).is_err() {
                            if !stop.load(Ordering::Relaxed) {
                                stats.fail("FFmpeg stopped accepting audio");
                            }
                            break;
                        }
                    }
                    let _ = sock.shutdown(Shutdown::Both);
                },
            )?);
        }

        let log_thread = {
            let stats = stats.clone();
            thread::Builder::new()
                .name("output-log".into())
                .spawn(move || {
                    // FFmpeg separates progress updates with '\r', log lines with '\n'.
                    let mut reader = BufReader::new(stderr);
                    let mut buf = Vec::new();
                    loop {
                        let chunk = match reader.fill_buf() {
                            Ok([]) | Err(_) => break,
                            Ok(c) => c,
                        };
                        let n = chunk.len();
                        for &b in chunk {
                            if b == b'\r' || b == b'\n' {
                                if !buf.is_empty() {
                                    stats.ingest_line(&String::from_utf8_lossy(&buf));
                                    buf.clear();
                                }
                            } else if buf.len() < MAX_LOG_LINE {
                                buf.push(b); // a runaway line without a break is cut, not stored whole
                            }
                        }
                        reader.consume(n);
                    }
                    let _ = reader.fill_buf();
                })?
        };

        Ok(Self {
            video_tx: Some(video_tx),
            encoded: encoded.is_some(),
            nv12_input: encoded.is_none()
                && effective_conversion(&cfg.video) == ConversionMode::Ferrous
                && gpu_nv12_applies(&cfg.video),
            nv12_size: encoder_input_size(&cfg.video),
            video_closed,
            owed_frames: owed,
            stats,
            child,
            audio_stop,
            threads: {
                let mut t = vec![video_thread, log_thread];
                t.extend(audio_threads);
                t
            },
            stop_hooks: Vec::new(),
            target: cfg.target,
            started: Instant::now(),
        })
    }

    /// Hands a composed frame to the encoder without blocking the render loop.
    pub fn push_frame(&self, frame: &VideoFrame) {
        if self.encoded {
            return;
        }
        let Some(tx) = &self.video_tx else { return };
        match tx.try_send(VideoIn::Frame(frame.clone())) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
                // Cap the debt: replaying every skipped frame after a long stall would be a burst
                // of stale pictures. Past the cap the debt stops growing and video stays live.
                let _ = self
                    .owed_frames
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n < MAX_OWED_FRAMES).then_some(n + 1)
                    });
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// False once FFmpeg has exited or failed.
    pub fn is_running(&self) -> bool {
        if !self.stats.running.load(Ordering::Relaxed) {
            return false;
        }
        match self.child.lock().try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    self.stats.fail(&format!("FFmpeg exited with {status}"));
                } else {
                    self.stats.running.store(false, Ordering::Relaxed);
                }
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// True when the video arrives already compressed (Ferrous's own GPU encoder).
    pub fn encoded(&self) -> bool {
        self.encoded
    }

    /// Whether frames must carry BGRA pixels: not for a GPU-encoded output, nor for one that takes
    /// the GPU compositor's NV12 as it is (a hardware encoder, or a software encoder fed NV12).
    pub fn needs_bgra(&self) -> bool {
        !self.encoded && !self.nv12_input
    }

    /// Whether this output reads the GPU compositor's (video) NV12.
    pub fn takes_nv12(&self) -> bool {
        self.nv12_input
    }

    /// Registers a callback that runs exactly once when the output stops (gracefully or because it
    /// is dropped). A shared encoder keeps its subscription lease here so the last output to stop
    /// is the one that ends the encoder.
    pub fn add_stop_hook(&mut self, hook: Box<dyn FnOnce() + Send>) {
        self.stop_hooks.push(hook);
    }

    fn run_stop_hooks(&mut self) {
        for hook in self.stop_hooks.drain(..) {
            hook();
        }
    }

    /// The size of the NV12 picture this output takes from the compositor when it takes one
    /// (the encoder input size, which may be a scaled version of the canvas).
    pub fn nv12_size(&self) -> (u32, u32) {
        self.nv12_size
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().id()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Stops gracefully: closes both inputs so FFmpeg flushes and finalises,
    /// then waits up to 15 s before killing it.
    pub fn stop(mut self) -> anyhow::Result<()> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> anyhow::Result<()> {
        // Detach from a shared encoder first: the output is stopping, so its subscriber must not
        // hold the encoder open while FFmpeg drains (and the last one to stop ends the encoder).
        self.run_stop_hooks();
        self.video_tx.take();
        self.video_closed.store(true, Ordering::Relaxed);
        self.audio_stop.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + STOP_GRACE;
        // The writer threads can be stuck in a pipe write if FFmpeg has stopped reading (a stalled
        // network stream, say). Waiting for them with no limit would freeze whoever pressed Stop,
        // so past the deadline FFmpeg is killed, which fails the writes and lets the threads end.
        let mut killed = false;
        while self.threads.iter().any(|t| !t.is_finished()) {
            if !killed && Instant::now() > deadline {
                let _ = self.child.lock().kill();
                killed = true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        if killed {
            let _ = self.child.lock().wait();
            self.stats.running.store(false, Ordering::Relaxed);
            anyhow::bail!("FFmpeg didn't finish in time and was killed");
        }
        loop {
            let mut child = self.child.lock();
            match child.try_wait()? {
                Some(status) => {
                    self.stats.running.store(false, Ordering::Relaxed);
                    if status.success() {
                        return Ok(());
                    }
                    anyhow::bail!("FFmpeg exited with {status}: {}", self.stats.last_error());
                }
                None if Instant::now() > deadline => {
                    let _ = child.kill();
                    self.stats.running.store(false, Ordering::Relaxed);
                    anyhow::bail!("FFmpeg didn't finish in time and was killed");
                }
                None => {}
            }
            drop(child);
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            if let Err(e) = self.shutdown() {
                log::warn!("output stop: {e}");
            }
        }
    }
}

/// Concatenates the newest replay segments covering `seconds` into `out`.
pub fn save_replay(
    ffmpeg_path: &Path,
    dir: &Path,
    seconds: u32,
    segment_secs: u32,
    out: &Path,
    format: RecordingFormat,
) -> anyhow::Result<()> {
    let mut segs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ts"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    if segs.is_empty() {
        anyhow::bail!("the replay buffer is empty");
    }
    segs.sort();
    let want = (seconds.div_ceil(segment_secs.max(1)) + 1) as usize;
    let chosen = &segs[segs.len().saturating_sub(want)..];
    // MPEG-TS segments with continuous timestamps join byte for byte; FFmpeg's concat demuxer instead
    // spaced them by an estimated duration and left a gap of a few frames at every boundary.
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "mpegts",
        "-i",
        "pipe:0",
    ]);
    cmd.args(["-map", "0", "-c", "copy"]);
    if matches!(
        format,
        RecordingFormat::Mp4 | RecordingFormat::FragmentedMp4 | RecordingFormat::Mov
    ) {
        cmd.args(["-bsf:a", "aac_adtstoasc", "-movflags", "+faststart"]);
    }
    cmd.args(["-f", format.ffmpeg_muxer()]).arg(out);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // Drain stderr while waiting: a failing save must not fill the pipe and block FFmpeg.
    let stderr = child.stderr.take().expect("piped stderr");
    let log = thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut s = String::new();
        let _ = reader.read_to_string(&mut s);
        s
    });
    let files: Vec<PathBuf> = chosen.iter().map(|(_, p)| p.clone()).collect();
    let feeder = thread::spawn(move || {
        for f in files {
            // The segment being written now may be cut short mid-packet; FFmpeg resyncs on the next one.
            if let Ok(mut r) = std::fs::File::open(&f) {
                if std::io::copy(&mut r, &mut stdin).is_err() {
                    break;
                }
            }
        }
    });
    // A hung FFmpeg must not pin the caller (and its thread) forever: past the deadline it is
    // killed, and saving reports the failure.
    let mut status = None;
    let deadline = Instant::now() + REPLAY_SAVE_TIMEOUT;
    loop {
        if let Some(s) = child.try_wait()? {
            status = Some(s);
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let timed_out = status.is_none();
    // The feeder may still be blocked on a pipe nobody reads: it ends once its write fails, but
    // never join it (or the log reader) without a bound.
    let _ = join_bounded(feeder, Duration::from_secs(5));
    let stderr = join_bounded(log, Duration::from_secs(5)).unwrap_or_default();
    if timed_out {
        anyhow::bail!(
            "saving replay timed out after {} s",
            REPLAY_SAVE_TIMEOUT.as_secs()
        );
    }
    let status = status.expect("a status was recorded above");
    if !status.success() {
        anyhow::bail!("saving replay failed: {}", stderr.trim());
    }
    Ok(())
}

/// Waits for `handle` for at most `timeout`. `None` means the thread is still running and has
/// been detached: it ends on its own once its write to the dead child fails.
fn join_bounded<T>(handle: JoinHandle<T>, timeout: Duration) -> Option<T> {
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    handle.join().ok()
}

/// Longest FFmpeg message line kept (anything longer is cut).
const MAX_LOG_LINE: usize = 8 * 1024;

/// The stream keys inside output URLs in `argv` (what `redact` hides), so FFmpeg's own messages
/// can be scrubbed of them too. Too-short values are skipped: replacing them would mangle other text.
fn secrets_in(argv: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for a in argv {
        let lower = a.to_ascii_lowercase();
        let secret = if lower.starts_with("srt://") {
            a.split(['?', '&'])
                .find_map(|p| p.strip_prefix("streamid="))
                .map(str::to_string)
        } else if lower.starts_with("rtmp") || lower.starts_with("http") {
            a.rfind('/')
                .map(|i| a[i + 1..].split('?').next().unwrap_or("").to_string())
        } else {
            None
        };
        if let Some(s) = secret.filter(|s| s.len() >= 4) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

/// Hides stream keys in logs.
fn redact(argv: &[String]) -> Vec<String> {
    argv.iter()
        .map(|a| {
            let lower = a.to_ascii_lowercase();
            if lower.starts_with("rtmp") || lower.starts_with("srt://") || lower.starts_with("http")
            {
                match a.rfind('/') {
                    Some(i) if !lower.starts_with("srt://") => format!("{}/****", &a[..i]),
                    _ => a.split('?').next().unwrap_or("").to_string() + "?****",
                }
            } else {
                a.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved replay plays its segments back to back: no timestamp hole (a visible hitch) at the
    /// segment boundaries, in video or audio.
    #[test]
    fn saved_replay_has_no_gaps_between_segments() {
        let ff = Path::new("ffmpeg");
        if ffmpeg::command(ff).arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ferrous-replay-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The same segmenting as the replay buffer, from a B-frame stream with audio.
        let ok = ffmpeg::command(ff)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=60",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                "9",
            ])
            .args([
                "-c:v",
                "libx264",
                "-bf",
                "3",
                "-force_key_frames",
                "expr:gte(t,n_forced*2)",
                "-c:a",
                "aac",
            ])
            .args([
                "-f",
                "segment",
                "-segment_time",
                "2",
                "-segment_wrap",
                "18",
                "-segment_format",
                "mpegts",
            ])
            .arg(dir.join("seg%03d.ts"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let out = dir.join("out.mkv");
        save_replay(ff, &dir, 6, 2, &out, RecordingFormat::Mkv).unwrap();
        for stream in ["v", "a"] {
            let o = std::process::Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    stream,
                    "-show_entries",
                    "packet=pts_time",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&out)
                .output()
                .unwrap();
            let mut t: Vec<f64> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().trim_end_matches(',').parse().ok())
                .collect();
            t.sort_by(f64::total_cmp);
            assert!(t.len() > 100, "{stream}: {} packets", t.len());
            let worst = t.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
            assert!(worst < 0.03, "{stream}: a {:.0} ms hole", worst * 1000.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn urls() {
        assert_eq!(
            stream_url("rtmp://live.twitch.tv/app/", "abc"),
            "rtmp://live.twitch.tv/app/abc"
        );
        assert_eq!(
            stream_url("srt://host:9000", "k"),
            "srt://host:9000?streamid=k"
        );
        assert_eq!(
            stream_muxer("rtmps://a.rtmps.youtube.com:443/live2/x"),
            "flv"
        );
        assert_eq!(stream_muxer("srt://x:1"), "mpegts");
        assert_eq!(stream_muxer("https://whip.example/endpoint"), "whip");
    }

    #[test]
    fn encoded_input_is_copied_not_reencoded() {
        let c = cfg("h264_nvenc", ConversionMode::Ferrous);
        let j = build_args_for(&c, &[5000], Some("h264")).join(" ");
        assert!(j.contains("-f mpegts -i pipe:0"), "{j}");
        assert!(j.contains("-c:v copy"), "{j}");
        assert!(
            !j.contains("-c:v h264_nvenc") && !j.contains("-vf") && !j.contains("-fps_mode"),
            "{j}"
        );
    }

    fn cfg(encoder: &str, conversion: ConversionMode) -> OutputConfig {
        OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::File {
                path: "out.mkv".into(),
                format: RecordingFormat::Mkv,
            },
            video: VideoSettings {
                output_width: 1280,
                output_height: 720,
                conversion,
                ..Default::default()
            },
            encoder: EncoderSettings {
                encoder: encoder.into(),
                ..EncoderSettings::recording_default()
            },
            audio_codec: AudioCodec::Aac,
            audio_bitrate_kbps: 192,
            audio_tracks: vec![],
        }
    }

    #[test]
    fn args_ffmpeg_conversion_scales_bgra() {
        let j = build_args(&cfg("libx264", ConversionMode::Ffmpeg), &[5000]).join(" ");
        assert!(j.contains("-pix_fmt bgra -video_size 1920x1080 -framerate 60 -i pipe:0"));
        assert!(j.contains("tcp://127.0.0.1:5000?listen=1"));
        assert!(j.contains("scale=1280:720:flags=lanczos"));
        assert!(j.ends_with("-f matroska out.mkv"));
    }

    /// Every encoder takes the GPU's NV12 when the conversion is Ferrous's, whether the output size
    /// is the canvas or a scaled one. Software encoders (libx264/x265) get it too, with `format=` for
    /// their planar input; only the FFmpeg converter, the CPU renderer and odd canvases don't.
    #[test]
    fn gpu_nv12_applies_to_scaled_and_same_size_outputs() {
        use ferrous_core::RendererMode;
        let mk = |bw: u32, bh: u32, ow: u32, oh: u32, renderer, conversion| {
            let mut v = VideoSettings {
                base_width: bw,
                base_height: bh,
                output_width: ow,
                output_height: oh,
                renderer,
                conversion,
                ..Default::default()
            };
            v.fps = 60;
            gpu_nv12_applies(&v)
        };
        let gpu = RendererMode::Auto;
        let ferrous = ConversionMode::Ferrous;
        // Same size: the old behaviour.
        assert!(mk(1920, 1080, 1920, 1080, gpu, ferrous));
        // Scaled: 1440p canvas, 1080p output, made in the GPU conversion pass.
        assert!(mk(2560, 1440, 1920, 1080, gpu, ferrous));
        assert!(mk(2560, 1440, 1280, 720, gpu, ferrous));
        // Not on the CPU renderer and not when FFmpeg converts.
        assert!(!mk(2560, 1440, 1920, 1080, RendererMode::Cpu, ferrous));
        assert!(!mk(2560, 1440, 1920, 1080, gpu, ConversionMode::Ffmpeg));
        // An odd canvas can't feed NV12 at the canvas size (the existing rule).
        assert!(!mk(1919, 1079, 1920, 1080, gpu, ferrous));
    }

    #[test]
    fn args_ferrous_conversion_pipes_yuv_at_output_size() {
        // Software encoders get the same NV12 as hardware ones; FFmpeg only deinterleaves the chroma
        // planes for its planar input, so the pipe is still 1.5 bytes a pixel.
        let j = build_args(&cfg("libx264", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(
            j.contains("-pix_fmt nv12 -color_range tv -colorspace bt709"),
            "{j}"
        );
        assert!(
            j.contains("-video_size 1280x720 -framerate 60 -i pipe:0"),
            "{j}"
        );
        assert!(j.contains("-vf format=yuv420p"), "{j}");
        assert!(!j.contains("scale="), "{j}");
        let j = build_args(&cfg("h264_nvenc", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(j.contains("-pix_fmt nv12"), "{j}");
        assert!(!j.contains("-vf format="), "{j}");
    }

    #[test]
    fn vendor_neutral_gpu_encoders_upload_to_the_device() {
        let j = build_args(&cfg("hevc_d3d12va", ConversionMode::Ferrous), &[5000]).join(" ");
        // The device comes before the inputs (-thread_queue_size follows only when this FFmpeg accepts it).
        assert!(
            j.contains("-y -init_hw_device d3d12va=ember -filter_hw_device ember -"),
            "{j}"
        );
        assert!(
            j.find("-init_hw_device").unwrap() < j.find("-i pipe:0").unwrap(),
            "{j}"
        );
        assert!(j.contains("-vf hwupload"), "{j}");
        assert!(
            j.contains("-rc_mode") && j.contains("-c:v hevc_d3d12va"),
            "{j}"
        );
        let j = build_args(&cfg("av1_vulkan", ConversionMode::Ffmpeg), &[5000]).join(" ");
        assert!(j.contains("-init_hw_device vulkan=ember"), "{j}");
        assert!(j.contains("format=nv12,hwupload"), "{j}");
    }

    /// Live streams must not buffer seconds of input: only files and replay segments may.
    #[test]
    fn live_targets_buffer_far_less_than_files() {
        let mut c = cfg("libx264", ConversionMode::Ffmpeg);
        assert_eq!(input_queue(false), &["-thread_queue_size", "1024"]);
        assert_eq!(input_queue(true), &["-thread_queue_size", "32"]);
        assert!(!Target::File {
            path: "out.mkv".into(),
            format: RecordingFormat::Mkv,
        }
        .is_live());

        let file = build_args(&c, &[5000]).join(" ");
        assert!(file.contains("-max_muxing_queue_size 4096"), "{file}");
        if file.contains("-thread_queue_size") {
            assert!(file.contains("-thread_queue_size 1024"), "{file}");
        }

        c.target = Target::Stream {
            url: "rtmp://live.example.com/app/key".into(),
        };
        assert!(c.target.is_live());
        let live = build_args(&c, &[5000]).join(" ");
        assert!(live.contains("-max_muxing_queue_size 256"), "{live}");
        assert!(!live.contains("-max_muxing_queue_size 4096"), "{live}");
        assert!(!live.contains("-thread_queue_size 1024"), "{live}");
        // Both the video and the audio input get the small queue (when this FFmpeg takes it).
        if live.contains("-thread_queue_size") {
            assert_eq!(live.matches("-thread_queue_size 32").count(), 2, "{live}");
        }
    }

    /// Replay segments are written locally, so they keep the file-sized queues.
    #[test]
    fn replay_segments_keep_the_file_queue_sizes() {
        let mut c = cfg("libx264", ConversionMode::Ffmpeg);
        c.target = Target::Replay {
            dir: "segments".into(),
            segment_secs: 2,
            count: 30,
        };
        assert!(!c.target.is_live());
        let j = build_args(&c, &[5000]).join(" ");
        assert!(j.contains("-max_muxing_queue_size 4096"), "{j}");
        if j.contains("-thread_queue_size") {
            assert!(j.contains("-thread_queue_size 1024"), "{j}");
        }
    }

    /// A long encoder stall must not turn into an unbounded burst of stale frames.
    #[test]
    fn stalled_encoder_debt_and_replay_save_are_bounded() {
        assert!((8..=16).contains(&MAX_OWED_FRAMES));
        assert!(REPLAY_SAVE_TIMEOUT >= Duration::from_secs(30));
        assert!(AUDIO_WRITE_TIMEOUT <= Duration::from_secs(5));
    }

    /// An FFmpeg that stops reading its input (a stalled stream) must not make Stop hang.
    #[cfg(unix)]
    #[test]
    fn stop_does_not_hang_when_ffmpeg_stops_reading() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ferrous-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-ffmpeg");
        std::fs::write(&fake, "#!/bin/sh\nexec sleep 120\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut c = cfg("libx264", ConversionMode::Ffmpeg);
        c.ffmpeg = fake;
        let out = Output::start(c, vec![]).unwrap();
        let frame = VideoFrame::solid(1280, 720, [1, 2, 3, 255]);
        for _ in 0..40 {
            out.push_frame(&frame); // fills the pipe: the writer thread blocks in write_all
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(out.stop().is_err());
        });
        let killed = done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("Stop hung on a stalled FFmpeg");
        assert!(killed, "a stalled FFmpeg should be reported as killed");
    }

    /// End to end through real FFmpeg: an Ferrous-converted recording decodes
    /// to the same picture as one FFmpeg converted itself.
    #[test]
    fn ferrous_conversion_matches_ffmpeg_conversion() {
        let ffmpeg = std::path::PathBuf::from("ffmpeg");
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        let dir = std::env::temp_dir().join("ferrous-convert-e2e");
        std::fs::create_dir_all(&dir).unwrap();
        // A colourful gradient with fine detail, 640x360 -> 320x180.
        let (w, h) = (640u32, 360u32);
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = (x * 255 / w) as u8;
                let g = (y * 255 / h) as u8;
                let b = if (x / 8 + y / 8) % 2 == 0 { 220 } else { 40 };
                data.extend_from_slice(&[b, g, r, 255]);
            }
        }
        let frame = VideoFrame::new(w, h, data);
        let decode = |mode: ConversionMode, name: &str| -> Vec<u8> {
            let path = dir.join(name);
            let mut c = cfg("libx264", mode);
            c.ffmpeg = ffmpeg.clone();
            c.video = VideoSettings {
                base_width: w,
                base_height: h,
                output_width: 320,
                output_height: 180,
                fps: 30,
                conversion: mode,
                ..Default::default()
            };
            c.encoder.rate_control = ferrous_core::RateControl::Quality;
            c.encoder.quality = 0; // lossless-ish
            c.target = Target::File {
                path: path.clone(),
                format: RecordingFormat::Mkv,
            };
            // FFmpeg waits for audio before reading video, so feed silence.
            let (tx, rx) = crossbeam_channel::unbounded();
            let out = Output::start(c, vec![rx]).unwrap();
            for _ in 0..15 {
                for _ in 0..4 {
                    let _ = tx.send(Arc::new(vec![0f32; 480 * 2]));
                }
                out.push_frame(&frame);
                std::thread::sleep(std::time::Duration::from_millis(33));
            }
            out.stop().unwrap();
            let o = std::process::Command::new(&ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert_eq!(
                o.stdout.len(),
                320 * 180 * 3,
                "{}",
                String::from_utf8_lossy(&o.stderr)
            );
            o.stdout
        };
        let a = decode(ConversionMode::Ferrous, "ember.mkv");
        let b = decode(ConversionMode::Ffmpeg, "ffmpeg.mkv");
        let mse = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (*x as f64 - *y as f64).powi(2))
            .sum::<f64>()
            / a.len() as f64;
        let psnr = 10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10();
        println!("Ferrous Studio vs FFmpeg conversion PSNR: {psnr:.1} dB");
        assert!(psnr > 30.0, "PSNR {psnr:.1} dB");
    }

    /// A software encoder reads the same picture on the new NV12 pipe as on the old planar I420 one:
    /// same converter, same samples, same CQP. The NV12 pipe is what lets the GPU compositor hand
    /// libx264/libx265 1.5 bytes a pixel instead of a 4-byte BGRA read-back.
    #[test]
    fn software_encoder_reads_nv12_without_a_quality_change() {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("ferrous-nv12-software-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (640u32, 360u32);
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = (x * 255 / w) as u8;
                let g = (y * 255 / h) as u8;
                let b = if (x / 8 + y / 8) % 2 == 0 { 220 } else { 40 };
                data.extend_from_slice(&[b, g, r, 255]);
            }
        }
        let frame = VideoFrame::new(w, h, data);
        let record = |renderer: ferrous_core::RendererMode, name: &str| -> (Vec<u8>, bool, bool) {
            let mut c = cfg("libx264", ConversionMode::Ferrous);
            c.video = VideoSettings {
                base_width: w,
                base_height: h,
                output_width: w,
                output_height: h,
                fps: 30,
                renderer,
                conversion: ConversionMode::Ferrous,
                ..Default::default()
            };
            c.encoder.rate_control = ferrous_core::RateControl::Cqp;
            c.encoder.quality = 23;
            let path = dir.join(name);
            c.target = Target::File {
                path: path.clone(),
                format: RecordingFormat::Mkv,
            };
            let out = Output::start(c, vec![]).unwrap();
            let (nv12, bgra) = (out.takes_nv12(), out.needs_bgra());
            for _ in 0..20 {
                out.push_frame(&frame);
                std::thread::sleep(std::time::Duration::from_millis(33));
            }
            out.stop().unwrap();
            let o = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert_eq!(
                o.stdout.len(),
                (w * h * 3) as usize,
                "{}",
                String::from_utf8_lossy(&o.stderr)
            );
            (o.stdout, nv12, bgra)
        };
        // Renderer Auto: the GPU-style pipe (NV12 from the converter, no BGRA needed).
        let (nv12, takes_nv12, needs_bgra) = record(ferrous_core::RendererMode::Auto, "nv12.mkv");
        assert!(takes_nv12 && !needs_bgra, "the software output takes NV12");
        // The CPU renderer keeps the old path: planar I420 converted from BGRA.
        let (i420, takes_nv12, needs_bgra) = record(ferrous_core::RendererMode::Cpu, "i420.mkv");
        assert!(
            !takes_nv12 && needs_bgra,
            "the CPU renderer keeps the BGRA/I420 path"
        );
        let mse = nv12
            .iter()
            .zip(&i420)
            .map(|(a, b)| (*a as f64 - *b as f64).powi(2))
            .sum::<f64>()
            / nv12.len() as f64;
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        };
        println!("software NV12 vs I420 at CQP 23: {psnr:.2} dB");
        assert!(
            psnr >= 45.0,
            "the NV12 pipe changed the decoded picture: {psnr:.2} dB"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Throughput of the converter on a 1080p and a 4K canvas.
    #[test]
    fn converter_throughput() {
        for (w, h, ow, oh) in [
            (1920u32, 1080u32, 1920u32, 1080u32),
            (3840, 2160, 3840, 2160),
            (3840, 2160, 1920, 1080),
        ] {
            let src = vec![128u8; (w * h * 4) as usize];
            let c = convert::Converter::new((w, h), (ow, oh), convert::YuvLayout::Nv12);
            let mut out = Vec::new();
            c.convert(&src, &mut out);
            let n = 10;
            let t = Instant::now();
            for _ in 0..n {
                c.convert(&src, &mut out);
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            println!(
                "{w}x{h} -> {ow}x{oh} NV12: {ms:.2} ms/frame, pipe {:.1} MB/frame (BGRA would be {:.1})",
                out.len() as f64 / 1e6,
                (w * h * 4) as f64 / 1e6
            );
        }
    }

    #[test]
    fn ffmpeg_messages_lose_the_stream_key() {
        let argv: Vec<String> = ["-f", "flv", "rtmp://live.example.com/app/abcd-1234-secret"]
            .map(String::from)
            .to_vec();
        let stats = OutputStats::default();
        stats.set_secrets(secrets_in(&argv));
        stats.ingest_line("[tcp @ 0x1] Connection to tcp://live.example.com failed; Failed to open rtmp://live.example.com/app/abcd-1234-secret");
        let shown = stats.last_error();
        assert!(!shown.contains("abcd-1234-secret"), "{shown}");
        assert!(shown.contains("****"));
        let srt: Vec<String> = vec!["srt://host:9000?mode=caller&streamid=live_key_99".into()];
        assert_eq!(secrets_in(&srt), vec!["live_key_99".to_string()]);
    }

    #[test]
    fn recording_names_stay_inside_the_folder() {
        for bad in ["../../evil", "a/b\\c", "%Q%!", "", "CON", "..", "x:y*z"] {
            let s = recording_stem(bad);
            assert!(
                !s.is_empty() && !s.contains(['/', '\\', ':', '*']) && !s.contains(".."),
                "{bad:?} -> {s:?}"
            );
        }
        assert_eq!(recording_stem("clip"), "clip");
    }

    #[test]
    fn redacts_keys() {
        let r = redact(&["rtmp://live.twitch.tv/app/live_123_secret".into()]);
        assert_eq!(r[0], "rtmp://live.twitch.tv/app/****");
    }

    #[test]
    fn every_audio_track_gets_async_resampling() {
        let j = build_args(&cfg("libx264", ConversionMode::Ffmpeg), &[5000, 5001]).join(" ");
        for i in 0..2 {
            assert!(
                j.contains(&format!("-filter:a:{i} aresample=async=1:first_pts=0")),
                "{j}"
            );
        }
        assert!((10..=20).contains(&EARLY_MAX_CHUNKS));
    }

    #[test]
    fn audio_is_piped_as_little_endian_f32() {
        use std::io::Read as _;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let writer = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            write_audio(&mut sock, &[1.0, -2.5, 3.25]).unwrap();
        });
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut bytes = [0u8; 12];
        sock.read_exact(&mut bytes).unwrap();
        let got: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        assert_eq!(got, vec![1.0, -2.5, 3.25]);
        writer.join().unwrap();
    }

    // ---- shared encoder hub -------------------------------------------------------------

    fn frame(pts: u64, keyframe: bool, tag: u8) -> (EncodedFrame, Arc<[u8]>) {
        let data: Arc<[u8]> = Arc::from(vec![tag; 8]);
        let f = EncodedFrame {
            data: data.clone(),
            pts,
            dts: pts as i64,
            keyframe,
        };
        (f, data)
    }

    /// Collects `want` packets from a hub subscriber, waiting for its delivery thread.
    fn collect(rx: &Receiver<EncodedFrame>, want: usize) -> Vec<EncodedFrame> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut out = Vec::new();
        while out.len() < want && Instant::now() < deadline {
            if let Ok(p) = rx.recv_timeout(Duration::from_millis(20)) {
                out.push(p);
            }
        }
        out
    }

    /// Two sinks get byte-identical packets from one publish, and both share the one allocation.
    #[test]
    fn hub_delivers_identical_packets_to_every_sink() {
        let hub = PacketHub::new();
        let (tx_a, rx_a) = bounded(16);
        let (tx_b, rx_b) = bounded(16);
        let _a = hub.subscribe(16, move |p| tx_a.send(p).is_ok());
        let _b = hub.subscribe(16, move |p| tx_b.send(p).is_ok());
        let (f, alloc) = frame(0, true, 7);
        assert!(hub.publish(f));
        let (f, _) = frame(1, false, 9);
        assert!(hub.publish(f));
        let a = collect(&rx_a, 2);
        let b = collect(&rx_b, 2);
        assert_eq!(a.len(), 2);
        assert_eq!(b.len(), 2);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.data, y.data);
            assert_eq!((x.pts, x.dts, x.keyframe), (y.pts, y.dts, y.keyframe));
        }
        assert!(Arc::ptr_eq(&a[0].data, &alloc), "one packet, one copy");
        assert!(Arc::ptr_eq(&a[0].data, &b[0].data));
    }
    /// A sink that is already slow (its delivery thread is blocked) never stalls `publish`, and it
    /// resumes on a keyframe with its own zero PTS while the fast sink sees every packet.
    #[test]
    fn hub_slow_sink_does_not_block_and_resumes_at_a_keyframe() {
        let hub = PacketHub::new();
        let (release, released) = bounded::<()>(1);
        let (started, running) = bounded::<()>(1);
        let (slow_tx, slow_rx) = bounded(16);
        let mut first = true;
        let _slow = hub.subscribe(1, move |p| {
            if first {
                first = false;
                let _ = started.send(());
                let _ = released.recv(); // block this subscriber's delivery thread
            }
            slow_tx.send(p).is_ok()
        });
        let (fast_tx, fast_rx) = bounded(64);
        let _fast = hub.subscribe(64, move |p| fast_tx.send(p).is_ok());

        let (f, _) = frame(0, true, 1);
        assert!(hub.publish(f));
        running.recv_timeout(Duration::from_secs(1)).unwrap();
        let started = Instant::now();
        for pts in 1..40 {
            let (f, _) = frame(pts, false, 1);
            assert!(hub.publish(f), "the slow sink must not stall the hub");
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "publish blocked on a stalled subscriber"
        );
        assert_eq!(
            collect(&fast_rx, 40).len(),
            40,
            "the fast sink got every packet"
        );
        assert!(
            hub.publish(frame(100, false, 1).0),
            "drops until a keyframe"
        );
        assert!(hub.publish(frame(101, true, 1).0), "a full queue drops it");
        release.send(()).unwrap();
        // The slow sink drains what it queued: the join keyframe, then one P-frame.
        let drained = collect(&slow_rx, 2);
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].pts, 0);
        assert_eq!(drained[1].pts, 1);
        // With room again, the next keyframe resumes it at its own zero.
        assert!(hub.publish(frame(200, true, 1).0));
        let resumed = collect(&slow_rx, 1);
        assert_eq!(resumed.len(), 1);
        assert!(resumed[0].keyframe);
        assert_eq!(resumed[0].pts, 0, "a resumed sink starts at its own zero");
        assert!(hub.publish(frame(201, false, 1).0));
        let next = collect(&slow_rx, 1);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].pts, 1);
    }

    /// A sink that reports failure is removed; the other keeps running. The hub reports "empty"
    /// only after the last one leaves, which is what stops the encoder.
    #[test]
    fn hub_sink_failure_leaves_the_other_running() {
        let hub = PacketHub::new();
        let (keep_tx, keep_rx) = bounded(16);
        let keep = hub.subscribe(16, move |p| keep_tx.send(p).is_ok());
        let fails = hub.subscribe(16, |_| false);
        assert!(hub.publish(frame(0, true, 1).0));
        // Give the failing delivery thread a moment to observe the packet and exit.
        let deadline = Instant::now() + Duration::from_secs(1);
        while hub.subscriber_count() != 1 {
            assert!(Instant::now() < deadline, "failed sink was not removed");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            hub.publish(frame(1, false, 2).0),
            "the survivor keeps going"
        );
        assert_eq!(collect(&keep_rx, 2).len(), 2);
        drop(fails);
        drop(keep);
        let deadline = Instant::now() + Duration::from_secs(1);
        while hub.has_live_subscribers() {
            assert!(
                Instant::now() < deadline,
                "lease did not detach the last sink"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !hub.publish(frame(2, false, 3).0),
            "no sink -> stop encoder"
        );
    }

    /// A subscriber that joins mid-stream waits for a keyframe and then starts at PTS 0, while the
    /// streams already attached keep their timestamps untouched.
    #[test]
    fn hub_late_sink_starts_on_a_keyframe_at_zero() {
        let hub = PacketHub::new();
        let (first_tx, first_rx) = bounded(64);
        let _first = hub.subscribe(64, move |p| first_tx.send(p).is_ok());
        for pts in 0..10 {
            assert!(hub.publish(frame(pts, pts == 0, 1).0));
        }
        let (late_tx, late_rx) = bounded(64);
        let _late = hub.subscribe(64, move |p| late_tx.send(p).is_ok());
        for pts in 10..20 {
            assert!(hub.publish(frame(pts, false, 2).0));
        }
        assert_eq!(
            std::iter::from_fn(|| late_rx.try_recv().ok()).count(),
            0,
            "no join mid-GOP"
        );
        assert!(hub.publish(frame(20, true, 3).0));
        for pts in 21..23 {
            assert!(hub.publish(frame(pts, false, 3).0));
        }
        let late = collect(&late_rx, 3);
        assert_eq!(late[0].pts, 0);
        assert!(late[0].keyframe);
        assert_eq!(late[1].pts, 1);
        let first = collect(&first_rx, 23);
        assert_eq!(first[0].pts, 0);
        assert_eq!(
            first.last().unwrap().pts,
            22,
            "the first sink is not rebased"
        );
    }
}
