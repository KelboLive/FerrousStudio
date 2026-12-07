//! Recording and streaming outputs.
//!
//! Each output is one FFmpeg process: composed BGRA frames go in on stdin,
//! mixed 48 kHz float audio goes in over a loopback TCP socket, and FFmpeg
//! scales, encodes and muxes to a file or a live ingest URL.

pub mod convert;
pub mod es_mux;
mod join;
mod keyframe;
mod lifecycle;
pub mod recovery;
mod stats;

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use ferrous_core::{
    AudioCodec, ConversionMode, EncoderSettings, RecordingFormat, VideoFrame, VideoSettings,
};
use ferrous_encode::{args, ffmpeg};
use parking_lot::Mutex;

pub use join::{
    join_recording_segments, joined_recording_path, recording_segments, JoinError, JoinOutcome,
};
pub use keyframe::{KeyframeControl, KeyframeOutcome};
pub use lifecycle::{
    OutputEvent, OutputHandle, OutputPhase, OutputState, ReplayBuffer, StartCancel, StopReport,
    StopStatus,
};
pub use recovery::{
    is_recoverable, recovered_recording_path, recovery_delay, replay_generation_dir,
    MAX_OUTPUT_RECOVERIES, RECOVERY_DELAYS_SECS,
};
pub use stats::{classify_failure, FailureClass, OutputFailure, OutputStats};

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

/// The vertical companion file next to a recording: `base` with `-vertical` appended to the file
/// stem, before the extension — e.g. `2026-01-02 03-04-05.mkv` becomes
/// `2026-01-02 03-04-05-vertical.mkv` (`RecordSettings::vertical_too`, see
/// `docs/wip/vertical-record/REPORT.md` for why this convention and not a subfolder or a different
/// separator).
///
/// `base` already went through [`recording_path`]'s own existence check, so this does not repeat
/// one: unlike [`recovery::recovered_recording_path`]/`join::joined_recording_path`, which append a
/// suffix to a file that may already be on disk, `base` is the path this process is about to create
/// for the first time, and its `-vertical` twin is created at the same moment.
pub fn vertical_recording_path(base: &Path) -> PathBuf {
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    // `base`'s stem already went through `recording_stem`'s sanitizing, so it is valid UTF-8 in
    // practice; the fallback only guards a base path built some other way.
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("recording");
    match base.extension().and_then(|e| e.to_str()) {
        Some(ext) => dir.join(format!("{stem}-vertical.{ext}")),
        None => dir.join(format!("{stem}-vertical")),
    }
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

/// [`resolved_conversion`] for a particular encoder: Ferrous also wins on
/// "Auto" when the GPU hands over finished NV12 (no CPU work left to save
/// by letting FFmpeg do it).
pub fn effective_conversion(
    v: &VideoSettings,
    es: &ferrous_core::EncoderSettings,
) -> ConversionMode {
    match resolved_conversion(v) {
        ConversionMode::Ffmpeg
            if v.conversion == ConversionMode::Auto
                && GPU_NV12.load(std::sync::atomic::Ordering::Relaxed)
                && gpu_nv12_applies(v, es) =>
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

/// Whether the GPU compositor can hand this encoder its input directly: NV12 at the encoder's
/// input size, converted in Ferrous.
///
/// That is the canvas size (the old path, unchanged) or a smaller, same-aspect output size: P1-1
/// scales the canvas inside the NV12 conversion, so a 4K canvas -> 1080p output needs one pass over
/// 1080p instead of a BGRA read-back and a CPU downscale.
///
/// Still excluded, because either the compositor cannot serve this encoder or the change would not
/// remove work:
/// * a CPU renderer, and an encoder whose layout is I420 (software encoders);
/// * FFmpeg's own conversion (`ConversionMode::Ffmpeg`), where FFmpeg scales from BGRA itself;
/// * a different aspect than the canvas (the NV12 pass keeps the canvas picture undistorted, and
///   the engine composes at the base for those, so they keep the CPU conversion);
/// * an upscale. The pass would then cover more pixels than the base canvas and add GPU work
///   where nothing is read back smaller, which `GPU-BUDGET.md` does not allow.
pub fn gpu_nv12_applies(v: &VideoSettings, es: &ferrous_core::EncoderSettings) -> bool {
    let base = (v.base_width, v.base_height);
    let target = encoder_input_size(v);
    v.renderer != ferrous_core::RendererMode::Cpu
        && v.conversion != ConversionMode::Ffmpeg
        && encoder_layout(es) == convert::YuvLayout::Nv12
        && base.0.is_multiple_of(2)
        && base.1.is_multiple_of(2)
        && same_aspect(base, target)
        && target.0 <= base.0
        && target.1 <= base.1
}

/// Whether scaling one of these sizes to the other keeps the picture (no stretch): the fused NV12
/// pass samples the canvas by its target's own grid, so only a proportional target carries the
/// canvas picture to the encoder.
pub fn same_aspect(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 > 0
        && a.1 > 0
        && b.0 > 0
        && b.1 > 0
        && u64::from(a.0) * u64::from(b.1) == u64::from(a.1) * u64::from(b.0)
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

fn tqs() -> &'static [&'static str] {
    if INPUT_QUEUE_OPT.load(Ordering::Relaxed) == 2 {
        &[]
    } else {
        &["-thread_queue_size", "1024"]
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
    let converted = effective_conversion(v, &cfg.encoder) == ConversionMode::Ferrous;
    if let Some(fmt) = encoded {
        // The frames arrive wrapped in a small container that carries their exact timestamps
        // (see `es_mux`); a bare stream has none, and newer FFmpeg then starves the audio input.
        let container =
            es_mux::EsKind::from_format(fmt).map_or("mpegts", es_mux::EsKind::ffmpeg_format);
        push(&[tqs(), &["-f", container, "-i", "pipe:0"]].concat());
    } else if converted {
        let (w, h) = encoder_input_size(v);
        let size = format!("{w}x{h}");
        push(
            &[
                tqs(),
                &[
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    encoder_layout(&cfg.encoder).ffmpeg_pix_fmt(),
                ],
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
        push(&[tqs(), &["-f", "rawvideo", "-pix_fmt", "bgra"]].concat());
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    }
    // Inputs 1..: one mixed audio track each.
    for port in audio_ports {
        let audio_url = format!("tcp://127.0.0.1:{port}?listen=1");
        push(
            &[
                tqs(),
                &["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", &audio_url],
            ]
            .concat(),
        );
    }
    push(&["-map", "0:v"]);
    for i in 0..audio_ports.len() {
        push(&["-map", &format!("{}:a", i + 1)]);
    }

    let upload = hw.as_ref().map(|(_, f)| *f);
    if encoded.is_some() {
        push(&["-c:v", "copy"]);
    } else if converted {
        if let Some(f) = upload {
            push(&["-vf", f]);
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
        let live = matches!(cfg.target, Target::Stream { .. });
        a.extend(args::video_args(&cfg.encoder, v.fps, live));
    }

    match &cfg.target {
        Target::File { path, format } => {
            a.extend(args::audio_args(cfg.audio_codec, cfg.audio_bitrate_kbps));
            let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
            // A recording is written as it is produced, not held in FFmpeg's 32 KiB AVIO buffer:
            // if the encoder or device dies, the file already holds every packet up to that point
            // (M3's "leave the failed file as it was" must not mean "leave it empty").
            push(&["-flush_packets", "1"]);
            push(&["-max_muxing_queue_size", "4096"]);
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
            push(&["-max_muxing_queue_size", "4096"]);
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
            push(&["-max_muxing_queue_size", "4096"]);
            if mux == "flv" {
                push(&["-flvflags", "no_duration_filesize"]);
            }
            push(&["-f", mux, url]);
        }
    }
    a
}

/// How long Stop waits for FFmpeg to finish writing before killing it.
#[cfg(not(test))]
const STOP_GRACE: Duration = Duration::from_secs(15);
#[cfg(test)]
const STOP_GRACE: Duration = Duration::from_millis(1500);

/// How long Stop then waits for its writer threads to notice a killed FFmpeg before detaching
/// them. A thread stuck inside an OS call the kill did not unblock must not make Stop unbounded.
#[cfg(not(test))]
const STOP_JOIN_GRACE: Duration = Duration::from_secs(2);
#[cfg(test)]
const STOP_JOIN_GRACE: Duration = Duration::from_millis(500);

/// How long the audio writer keeps trying to connect once a stop arrived before FFmpeg opened its
/// audio input. FFmpeg opens `tcp://…?listen=1` by blocking in accept; connecting and closing at
/// once releases it, so the muxer can see EOF and finalise instead of waiting for a client that
/// will never come. Bounded so a muxer that never listens cannot delay the stop.
const CONNECT_ON_STOP: Duration = Duration::from_millis(1000);

/// The worst case a stop can take: FFmpeg's flush grace plus the thread join grace. A caller that
/// needs a hard deadline (a UI progress dialog, an ABI worker) may block slightly longer for the
/// final `wait`, but not by a meaningful amount.
#[cfg(not(test))]
pub const STOP_BOUND: Duration = Duration::from_secs(17);
#[cfg(test)]
pub const STOP_BOUND: Duration = Duration::from_secs(2);

/// What the output's video thread writes to FFmpeg.
enum VideoIn {
    Frame(VideoFrame),
    /// Compressed video from Ferrous's own encoder, with the time it became ready for the muxer.
    Packet(QueuedPacket),
}

/// One compressed frame from Ferrous's own encoder, in decode order (see [`es_mux::EsMux::frame`]).
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
}

/// A packet waiting in the output queue plus its B11 "packet ready" timestamp.
struct QueuedPacket {
    packet: EncodedFrame,
    ready: Instant,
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
    /// Which failure class a full queue means for this target (network for streams, disk for files).
    stalled: FailureClass,
}

impl PacketSink {
    /// Copies the encoder session's own encode-submission average into this output's stats, so the
    /// engine snapshot can report `encode_ms` for a zero-copy output (see
    /// [`OutputStats::set_encode_ms`]). The engine calls this once per packet from the drain thread.
    pub fn set_encode_ms(&self, ms: f32) {
        self.stats.set_encode_ms(ms);
    }

    /// Queues one compressed frame. Blocks briefly if FFmpeg is behind (the encoder must not lose
    /// packets: every later frame depends on the earlier ones). False once the output has stopped.
    ///
    /// The packet's ready timestamp is taken here, before the bounded send, so a blocked queue is
    /// included in the packet→mux latency.
    pub fn send(&self, packet: EncodedFrame) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        let ready = Instant::now();
        match self.tx.send_timeout(
            VideoIn::Packet(QueuedPacket { packet, ready }),
            self.timeout,
        ) {
            Ok(()) => true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => {
                self.stats
                    .fail_classified(self.stalled, "FFmpeg stopped accepting video");
                false
            }
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
        }
    }
}

/// A running output. Dropping it stops it cleanly.
pub struct Output {
    video_tx: Option<Sender<VideoIn>>,
    /// Video comes as compressed packets (raw frames must never be mixed in).
    encoded: bool,
    /// See [`PacketSink`].
    video_closed: Arc<AtomicBool>,
    /// Whether this output can take the GPU compositor's NV12 as it is when the pass writes this
    /// output's frame size, so frames don't need their BGRA read back.
    nv12_input: bool,
    /// The size this output asks the compositor for: the encoder input (output) size.
    frame_size: (u32, u32),
    /// The FFmpeg input is still `video.base_*` (FFmpeg conversion/custom arguments), so the
    /// compositor may not shrink this output below base.
    needs_base_frames: bool,
    owed_frames: Arc<AtomicU64>,
    pub stats: Arc<OutputStats>,
    /// Frame rate the video input is timestamped at (A/V drift uses it for raw frames).
    fps: u32,
    /// Phase, event channel and the terminal stop report. Cheap to clone; survives a stop.
    handle: OutputHandle,
    /// Serialises concurrent stops; the first one finalises, later ones read the cached report.
    stop_lock: Mutex<()>,
    /// The writer/log/audio threads, taken by the first stop. `None` once finalised.
    threads: Mutex<Option<Vec<JoinHandle<()>>>>,
    /// Delegates keyframe requests to an external encoder (zero-copy NVENC).
    keyframes: Arc<keyframe::KeyframeSlot>,
    child: Arc<Mutex<Child>>,
    audio_stop: Arc<AtomicBool>,
    pub target: Target,
    started: Instant,
}

impl Output {
    /// `audio` holds one receiver per entry in `cfg.tracks()`.
    pub fn start(cfg: OutputConfig, audio: Vec<Receiver<AudioChunk>>) -> anyhow::Result<Self> {
        Self::start_with(cfg, audio, None, None)
    }

    /// [`start`](Self::start) with a token that aborts a start still preparing.
    ///
    /// The token is checked before FFmpeg is probed, before it is spawned and once more immediately
    /// after: a cancellation after the spawn kills the muxer, waits for it and removes the partial
    /// recording, so the caller can treat `Err` as "nothing was left behind".
    pub fn start_cancellable(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        cancel: &StartCancel,
    ) -> anyhow::Result<Self> {
        Self::start_with(cfg, audio, None, Some(cancel))
    }

    /// An output whose video is compressed by Ferrous itself (`format`: `h264`, `hevc` or `obu`);
    /// feed it through the returned sink. FFmpeg only muxes and sends.
    pub fn start_encoded(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        format: &str,
    ) -> anyhow::Result<(Self, PacketSink)> {
        Self::start_encoded_with_keyframe(cfg, audio, format, None)
    }

    /// [`start_encoded`](Self::start_encoded) with a handle to the external encoder's existing
    /// force-keyframe control.
    ///
    /// For a zero-copy NVENC output this is normally a closure over
    /// `ferrous_nvenc::Session::force_keyframe` or `ConsumerHub::request_keyframe`; it makes the
    /// next picture an IDR. Pass `None` when no handle is available (then
    /// [`request_keyframe`](Self::request_keyframe) reports
    /// [`KeyframeOutcome::RestartRequired`]). Install one later with
    /// [`set_keyframe_control`](Self::set_keyframe_control).
    pub fn start_encoded_with_keyframe(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        format: &str,
        keyframe: Option<Arc<dyn KeyframeControl>>,
    ) -> anyhow::Result<(Self, PacketSink)> {
        Self::start_encoded_with_keyframe_cancellable(cfg, audio, format, keyframe, None)
    }

    /// [`start_encoded_with_keyframe`](Self::start_encoded_with_keyframe) with a start token.
    pub fn start_encoded_with_keyframe_cancellable(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        format: &str,
        keyframe: Option<Arc<dyn KeyframeControl>>,
        cancel: Option<&StartCancel>,
    ) -> anyhow::Result<(Self, PacketSink)> {
        let live = matches!(cfg.target, Target::Stream { .. });
        let stalled = if live {
            FailureClass::Network
        } else {
            // A file output that stops accepting video is not necessarily a disk problem: the
            // encoder may have died. FFmpeg's own last message names a real disk error (full,
            // permission denied) and wins in `OutputStats::fail_classified`; without one this
            // stays Unknown, which M3 may retry.
            FailureClass::Unknown
        };
        let out = Self::start_with(cfg, audio, Some(format), cancel)?;
        if let Some(keyframe) = keyframe {
            out.set_keyframe_control(keyframe);
        }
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
            stalled,
        };
        Ok((out, sink))
    }

    fn start_with(
        cfg: OutputConfig,
        audio: Vec<Receiver<AudioChunk>>,
        encoded: Option<&str>,
        cancel: Option<&StartCancel>,
    ) -> anyhow::Result<Self> {
        let cancelled = |cancel: Option<&StartCancel>| cancel.is_some_and(|c| c.is_cancelled());
        if cancelled(cancel) {
            anyhow::bail!("the start was cancelled");
        }
        let mut ports = Vec::new();
        for _ in 0..audio.len() {
            let l = TcpListener::bind("127.0.0.1:0")?;
            ports.push(l.local_addr()?.port());
        }
        probe_input_queue_option(&cfg.ffmpeg);
        if cancelled(cancel) {
            anyhow::bail!("the start was cancelled");
        }
        let argv = build_args_for(&cfg, &ports, encoded);
        log::info!("ffmpeg {}", redact(&argv).join(" "));

        // Only what this call creates may be removed on cancellation: `-y` overwrites an existing
        // path, and a cancelled start must not delete a file or a replay segment it did not write.
        let file_existed = match &cfg.target {
            Target::File { path, .. } => path.exists(),
            _ => true,
        };
        let replay_existing = match &cfg.target {
            Target::Replay { dir, .. } => segment_files(dir),
            _ => Vec::new(),
        };
        let mut child = ffmpeg::command(&cfg.ffmpeg)
            .args(&argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                anyhow::anyhow!("couldn't launch FFmpeg ({}): {e}", cfg.ffmpeg.display())
            })?;
        if cancelled(cancel) {
            // The muxer may already have opened the file. Kill it, wait for it (so no thread or
            // child outlives this call) and remove the partial recording.
            let _ = child.kill();
            let _ = child.wait();
            if !file_existed {
                if let Target::File { path, .. } = &cfg.target {
                    let _ = std::fs::remove_file(path);
                }
            }
            if let Target::Replay { dir, .. } = &cfg.target {
                for segment in segment_files(dir) {
                    if !replay_existing.contains(&segment) {
                        let _ = std::fs::remove_file(segment);
                    }
                }
            }
            anyhow::bail!("the start was cancelled");
        }
        let mut stdin = child.stdin.take().expect("stdin piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let child = Arc::new(Mutex::new(child));

        let stats = Arc::new(OutputStats::default());
        stats.set_secrets(secrets_in(&argv));
        stats.running.store(true, Ordering::Relaxed);
        let started = Instant::now();
        // The lifecycle handle exists before any writer thread so a failure it reports is observed
        // by a stop that races the start.
        let handle = OutputHandle::new(stats.clone(), cfg.target.clone(), started);
        let keyframes = Arc::new(keyframe::KeyframeSlot::new(
            stats.clone(),
            encoded.is_some(),
        ));
        let owed = Arc::new(AtomicU64::new(0));
        let audio_stop = Arc::new(AtomicBool::new(false));
        // Conversion is decided from the configuration, but the source size is taken from each
        // frame: P0-6 composes below the base (at the encoder output size), so the converter's
        // source can shrink after the output was started. The destination stays the encoder input.
        let convert = effective_conversion(&cfg.video, &cfg.encoder) == ConversionMode::Ferrous;
        let convert_layout = encoder_layout(&cfg.encoder);
        let convert_size = encoder_input_size(&cfg.video);
        let base_size = (cfg.video.base_width, cfg.video.base_height);
        // A few frames of buffer; more just adds latency and memory.
        // Compressed live streams get a small queue: a multi-second backlog makes the stream
        // permanently late after any muxer/network hiccup. Files and replay segments can buffer more.
        let live = matches!(cfg.target, Target::Stream { .. });
        // A full pipe means the network for a stream; for a file the cause is whatever FFmpeg says
        // (a disk error) or Unknown when it said nothing (a dead encoder).
        let stalled = if live {
            FailureClass::Network
        } else {
            FailureClass::Unknown
        };
        // Per-output B11 logging is opt-in and does not allocate on the packet path.
        let perf_log =
            std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
        let label = output_label(&cfg.target);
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
            let life = handle.clone();
            thread::Builder::new().name("output-video".into()).spawn(move || {
                let mut yuv = Vec::new();
                let mut converted: Option<Arc<Vec<u8>>> = None;
                // Built from the first frame's size (the compose size); rebuilt if it changes.
                let mut converter: Option<((u32, u32), convert::Converter)> = None;
                let mut last_perf = Instant::now();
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
                        VideoIn::Packet(q) => {
                            let QueuedPacket { packet: p, ready } = q;
                            es_buf.clear();
                            match es.as_mut() {
                                Some(m) => m.frame(&p.data, p.pts, p.dts, p.keyframe, &mut es_buf),
                                None => es_buf.extend_from_slice(&p.data),
                            }
                            if stdin.write_all(&es_buf).is_err() {
                                stats.fail_classified(
                                    stalled,
                                    "FFmpeg stopped accepting video",
                                );
                                life.failed();
                                break;
                            }
                            stats.record_mux_wait(ready.elapsed());
                            stats.record_video_pts(p.pts);
                            stats.frames_written.fetch_add(1, Ordering::Relaxed);
                            stats.bytes_piped.fetch_add(p.data.len() as u64, Ordering::Relaxed);
                            life.started();
                            if perf_log && last_perf.elapsed() >= Duration::from_secs(5) {
                                last_perf = Instant::now();
                                stats.log_mux_wait(&label);
                            }
                            continue;
                        }
                        VideoIn::Frame(f) => f,
                    };
                    // The GPU's NV12 needs no BGRA (the compositor may not have read any back).
                    let ready = if convert {
                        let src = (frame.width, frame.height);
                        if converter.as_ref().is_none_or(|(s, _)| *s != src) {
                            converter = Some((
                                src,
                                convert::Converter::new(src, convert_size, convert_layout),
                            ));
                        }
                        converter
                            .as_ref()
                            .and_then(|(_, c)| c.ready_made(&frame))
                    } else {
                        None
                    };
                    if ready.is_none() {
                        // The first frame or two after an output starts can come from a GPU read-back
                        // that was requested before this output existed (only the preview wanted it,
                        // so it has no full picture). Nothing to write; the next frame has one.
                        if frame.byte_len() == 0 {
                            log::debug!("output: skipped a frame without a picture (output just started)");
                            continue;
                        }
                        if convert {
                            let expected = frame.width as usize * frame.height as usize * 4;
                            if frame.byte_len() != expected {
                                log::error!(
                                    "frame size mismatch: {frame:?}, expected {expected} BGRA bytes for {}x{}",
                                    frame.width,
                                    frame.height
                                );
                                continue;
                            }
                        } else {
                            let (bw, bh) = base_size;
                            let expected = bw as usize * bh as usize * 4;
                            if (frame.width, frame.height) != base_size || frame.byte_len() != expected
                            {
                                log::error!(
                                    "frame size mismatch: {frame:?}, FFmpeg input is {bw}x{bh}"
                                );
                                continue;
                            }
                        }
                    }
                    let bytes: &[u8] = match (&converter, ready) {
                        (_, Some(r)) => r,
                        (Some((_, c)), None) => {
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
                    // Encode submission: the frame goes into FFmpeg's encoder input here, so this is
                    // the tightest call the output owns on its per-frame path. It covers the pipe
                    // write and FFmpeg's input back-pressure; the BGRA→YUV conversion above, and
                    // FFmpeg's own scale/encode/mux, are not part of it (see
                    // `OutputStats::record_encode_submit`).
                    let submitting = Instant::now();
                    let written = stdin.write_all(bytes);
                    stats.record_encode_submit(submitting.elapsed());
                    if written.is_err() {
                        stats.fail_classified(stalled, "FFmpeg stopped accepting video");
                        life.failed();
                        break;
                    }
                    stats.frames_written.fetch_add(1, Ordering::Relaxed);
                    stats.bytes_piped.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    life.started();
                    // Repay frames skipped while the encoder was backed up, so
                    // video duration keeps tracking wall-clock (and audio).
                    while video_rx.is_empty() && owed.load(Ordering::Relaxed) > 0 {
                        owed.fetch_sub(1, Ordering::Relaxed);
                        if stdin.write_all(bytes).is_err() {
                            break;
                        }
                    }
                }
                drop(stdin); // EOF -> FFmpeg finalises the file
            })?
        };

        // One writer per track: FFmpeg probes input N (reading data) before it
        // listens on input N+1, so tracks must connect and send independently.
        let mut audio_threads = Vec::new();
        for (index, (port, rx)) in ports.iter().copied().zip(audio).enumerate() {
            let (stop, stats) = (audio_stop.clone(), stats.clone());
            let life = handle.clone();
            let child = child.clone();
            // Every track carries the same mixer timeline; one of them is enough for A/V drift.
            let drift_track = index == 0;
            audio_threads.push(thread::Builder::new().name("output-audio".into()).spawn(
                move || {
                    let deadline = Instant::now() + Duration::from_secs(15);
                    // FFmpeg opens this input only after it has read the start of the video, which can take
                    // seconds. Keep the audio from that wait (instead of letting the mixer drop it) so the
                    // sound starts with the first picture rather than seconds ahead of it.
                    let mut early: Vec<AudioChunk> = Vec::new();
                    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                    let mut give_up_at: Option<Instant> = None;
                    let mut sock = loop {
                        while let Ok(chunk) = rx.try_recv() {
                            early.push(chunk);
                        }
                        let stopping = stop.load(Ordering::Relaxed);
                        let retry = if stopping {
                            // The stop arrived before FFmpeg opened this input. Keep trying for a
                            // short window: FFmpeg may be blocked accepting it right now, and the
                            // connection below is what releases that accept. Once the child has
                            // exited there is nothing left to release.
                            let give_up =
                                *give_up_at.get_or_insert_with(|| Instant::now() + CONNECT_ON_STOP);
                            let alive =
                                child.lock().try_wait().is_ok_and(|status| status.is_none());
                            alive && Instant::now() < give_up
                        } else {
                            Instant::now() < deadline
                        };
                        // A bounded connect: a port in a transitional state (after a resume, or a
                        // listener that has just gone) can otherwise block inside the OS for many
                        // seconds, well past Stop's grace.
                        match TcpStream::connect_timeout(&address, Duration::from_millis(250)) {
                            Ok(s) => break s,
                            Err(_) if retry => thread::sleep(Duration::from_millis(20)),
                            Err(e) => {
                                if !stopping {
                                    stats.fail(&format!("FFmpeg audio input never opened: {e}"));
                                    life.failed();
                                }
                                return;
                            }
                        }
                    };
                    if stop.load(Ordering::Relaxed) {
                        // Connect-and-close: FFmpeg was waiting for this client. The shut socket
                        // gives it an immediate EOF, so the finalise proceeds instead of waiting.
                        let _ = sock.shutdown(Shutdown::Both);
                        return;
                    }
                    let _ = sock.set_nodelay(true);
                    let mut bytes = Vec::with_capacity(480 * 2 * 4);
                    for chunk in early.drain(..) {
                        bytes.clear();
                        for s in chunk.iter() {
                            bytes.extend_from_slice(&s.to_le_bytes());
                        }
                        if sock.write_all(&bytes).is_err() {
                            return;
                        }
                        if drift_track {
                            stats.record_audio_frames((chunk.len() / 2) as u64);
                        }
                    }
                    while !stop.load(Ordering::Relaxed) {
                        let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) else {
                            continue;
                        };
                        bytes.clear();
                        for s in chunk.iter() {
                            bytes.extend_from_slice(&s.to_le_bytes());
                        }
                        if sock.write_all(&bytes).is_err() {
                            break;
                        }
                        if drift_track {
                            stats.record_audio_frames((chunk.len() / 2) as u64);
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
                && effective_conversion(&cfg.video, &cfg.encoder) == ConversionMode::Ferrous
                && gpu_nv12_applies(&cfg.video, &cfg.encoder),
            frame_size: encoder_input_size(&cfg.video),
            needs_base_frames: encoded.is_none()
                && (effective_conversion(&cfg.video, &cfg.encoder) == ConversionMode::Ffmpeg
                    || !cfg.encoder.custom_args.trim().is_empty()),
            video_closed,
            owed_frames: owed,
            stats,
            fps: cfg.video.fps.max(1),
            handle,
            stop_lock: Mutex::new(()),
            keyframes,
            child,
            audio_stop,
            threads: Mutex::new(Some({
                let mut t = vec![video_thread, log_thread];
                t.extend(audio_threads);
                t
            })),
            target: cfg.target,
            started,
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
                self.owed_frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Fills a gap in the picture with `count` copies of `frame` (the last one published), for a
    /// stretch where the compositor could not produce any (a GPU device rebuild, M2 stage 3).
    ///
    /// One picture goes through the normal queue and the other `count - 1` are owed: the video
    /// thread repays them by writing the same bytes again once the queue is empty (the mechanism
    /// that repays frames skipped under back-pressure), so nothing here allocates, blocks or copies
    /// a frame. No effect on an output fed compressed packets (a GPU encoder restarts instead) or
    /// when the queue is full (the next real frame follows at once).
    pub fn repeat_frame(&self, frame: &VideoFrame, count: u32) {
        if self.encoded || count == 0 {
            return;
        }
        let Some(tx) = &self.video_tx else { return };
        if tx.try_send(VideoIn::Frame(frame.clone())).is_ok() {
            self.owed_frames
                .fetch_add(u64::from(count - 1), Ordering::Relaxed);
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
                    self.handle.failed();
                } else {
                    self.stats.running.store(false, Ordering::Relaxed);
                    self.handle.stopped();
                }
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// A cheap handle to this output's phase, counters and terminal report. It survives the output
    /// being stopped and dropped, so a shell can read the final bytes after `stop` returned.
    pub fn handle(&self) -> OutputHandle {
        self.handle.clone()
    }

    /// The output's phase and live counters (see [`OutputHandle::state`]).
    pub fn state(&self) -> OutputState {
        self.handle.state()
    }

    /// Bytes the muxer has produced so far (FFmpeg's `size=`, monotonic). 0 until FFmpeg reports
    /// its first progress line; the raw bytes handed to FFmpeg's input are `stats.bytes_piped`.
    pub fn bytes_written(&self) -> u64 {
        self.stats.muxer_bytes()
    }

    /// The muxer's current bitrate (kbit/s), as FFmpeg reports it. 0 until the first line.
    pub fn bitrate_kbps(&self) -> f32 {
        self.stats.bitrate_kbps()
    }

    /// Current A/V drift in milliseconds (video timeline minus audio), or `None` until both have
    /// reached FFmpeg. See [`OutputStats::av_drift_ms`]; the final figure is in
    /// [`StopReport::drift_ms`].
    pub fn av_drift_ms(&self) -> Option<f32> {
        self.stats.av_drift_ms(self.fps)
    }

    /// True when the video arrives already compressed (Ferrous's own GPU encoder).
    pub fn encoded(&self) -> bool {
        self.encoded
    }

    /// Installs/replaces the callback that forces the next picture of an external encoder to be a
    /// keyframe. No effect on an output that encodes through FFmpeg (see
    /// [`request_keyframe`](Self::request_keyframe)).
    pub fn set_keyframe_control(&self, control: Arc<dyn KeyframeControl>) {
        if self.encoded {
            self.keyframes.set(control);
        }
    }

    /// Asks a running output for a keyframe.
    ///
    /// * Zero-copy/NVENC outputs forward this to the encoder handle installed with
    ///   [`set_keyframe_control`](Self::set_keyframe_control): the next picture is an IDR.
    /// * FFmpeg-process outputs have no reliable in-place control (see [`crate::KeyframeOutcome`])
    ///   and return [`KeyframeOutcome::RestartRequired`]; the engine should restart the process or
    ///   cut a segment. This is reported, never faked.
    /// * A stopped/failed output returns [`KeyframeOutcome::NotRunning`] and calls nothing: its
    ///   session is gone, so the request is not queued. A restart starts a *new* output and asks that
    ///   one (the engine's `force_restart_idr`).
    pub fn request_keyframe(&self) -> KeyframeOutcome {
        if !self.is_running() {
            return KeyframeOutcome::NotRunning;
        }
        self.keyframes.request()
    }

    /// The first failure, if the output stopped because of one.
    pub fn failure(&self) -> Option<OutputFailure> {
        self.stats.failure()
    }

    /// The class of the first failure, if any (see [`FailureClass`]).
    pub fn failure_class(&self) -> Option<FailureClass> {
        self.stats.failure_class()
    }

    /// Whether frames must carry BGRA pixels when the picture comes from a compositor that makes
    /// no NV12 at all (the vertical canvas, which never fuses): every FFmpeg-encoded output needs
    /// them; a GPU-encoded output never looks at CPU pixels.
    ///
    /// The program picture asks [`Self::needs_bgra_at`] with the size the NV12 pass writes.
    pub fn needs_bgra_from_cpu(&self) -> bool {
        !self.encoded
    }

    /// Whether frames pushed to this output need BGRA pixels when the compositor's NV12 pass is
    /// writing `nv12` (the size the engine asked for, or the canvas when it did not ask).
    ///
    /// A takes-NV12 output is served only at exactly its own encoder input size: P1-1's fused scale
    /// writes the output size, so one pass serves the program. When the pass writes another size
    /// (a base-size consumer, another output's size, or no pass at all) this stays true and the
    /// output converts from the BGRA read-back as before.
    pub fn needs_bgra_at(&self, nv12: (u32, u32)) -> bool {
        !self.encoded && !(self.nv12_input && self.frame_size == nv12)
    }

    /// Whether this output reads the GPU compositor's (video) NV12.
    pub fn takes_nv12(&self) -> bool {
        self.nv12_input
    }

    /// The frame size this output wants the compositor to produce (its encoder input size).
    pub fn frame_size(&self) -> (u32, u32) {
        self.frame_size
    }

    /// Whether this output still pipes BGRA at `video.base_*` to FFmpeg, so the compositor must
    /// keep composing at base while it is running.
    pub fn needs_base_frames(&self) -> bool {
        self.needs_base_frames
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().id()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Stops gracefully: closes both inputs so FFmpeg flushes and finalises,
    /// then waits up to 15 s before killing it. The `anyhow` result is the same
    /// shape it has always had; [`stop_report`](Self::stop_report) carries the
    /// final byte count and terminal status.
    ///
    /// Idempotent: a second call returns the first call's outcome without
    /// touching FFmpeg again, so an explicit stop followed by a `Drop` (or two
    /// control paths racing) finalises once.
    pub fn stop(&self) -> anyhow::Result<()> {
        self.stop_report().result()
    }

    /// Stops the output and reports what the stop finally did: the terminal
    /// [`StopStatus`], the final bytes on disk / muxed for a stream, and the
    /// error if finalising failed.
    pub fn stop_report(&self) -> StopReport {
        let _serial = self.stop_lock.lock();
        if let Some(report) = self.handle.stop_report() {
            return report;
        }
        self.handle.stopping();
        self.video_closed.store(true, Ordering::Relaxed);
        self.audio_stop.store(true, Ordering::Relaxed);
        let threads = self.threads.lock().take().unwrap_or_default();
        let deadline = Instant::now() + STOP_GRACE;
        let hard_deadline = deadline + STOP_JOIN_GRACE;
        // The writer threads can be stuck in a pipe write if FFmpeg has stopped reading (a stalled
        // network stream, say). Waiting for them with no limit would freeze whoever pressed Stop,
        // so past the deadline FFmpeg is killed, which fails the writes and lets the threads end.
        // Threads that still do not end are detached after the join grace: Stop stays bounded even
        // if an OS call never returns.
        let mut killed = false;
        while threads.iter().any(|t| !t.is_finished()) {
            let now = Instant::now();
            if !killed && now >= deadline {
                let _ = self.child.lock().kill();
                killed = true;
            }
            if now >= hard_deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        for t in threads {
            if t.is_finished() {
                let _ = t.join();
            } else {
                // Its `Arc`s keep the stats alive; the child is already gone.
                log::warn!("output stop: a writer thread did not finish; detaching it");
            }
        }
        let mut error: Option<String> = None;
        if killed {
            let _ = self.child.lock().wait();
            error = Some("FFmpeg didn't finish in time and was killed".to_string());
        } else {
            loop {
                let mut child = self.child.lock();
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if !status.success() {
                            error = Some(format!(
                                "FFmpeg exited with {status}: {}",
                                self.stats.last_error()
                            ));
                        }
                        break;
                    }
                    Ok(None) if Instant::now() > deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        error = Some("FFmpeg didn't finish in time and was killed".to_string());
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        error = Some(format!("waiting for FFmpeg failed: {e}"));
                        break;
                    }
                }
                drop(child);
                thread::sleep(Duration::from_millis(50));
            }
        }
        self.stats.running.store(false, Ordering::Relaxed);
        // A failure a writer thread recorded (a pipe that broke mid-recording) still makes the
        // finalise a failure even when FFmpeg itself then exited cleanly.
        if error.is_none() {
            error = self.stats.failure().map(|failure| failure.message);
        }
        let frames_written = self.stats.frames_written.load(Ordering::Relaxed);
        let status = if error.is_some() {
            StopStatus::StoppedWithError
        } else if frames_written == 0 {
            // Nothing reached the muxer: there is no recording to speak of, so this is a cancelled
            // start rather than a stopped output.
            StopStatus::Cancelled
        } else {
            StopStatus::Stopped
        };
        let report = StopReport {
            status,
            bytes_written: self.handle.final_bytes(),
            bytes_piped: self.stats.bytes_piped.load(Ordering::Relaxed),
            frames_written,
            elapsed: self.started.elapsed(),
            drift_ms: self.stats.av_drift_ms(self.fps),
            error,
        };
        self.handle.finished(&report);
        report
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // `stop_report` is idempotent and cheap once the output was stopped explicitly.
        let report = self.stop_report();
        if let Some(error) = &report.error {
            log::warn!("output stop: {error}");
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
    let files: Vec<PathBuf> = chosen.iter().map(|(_, p)| p.clone()).collect();
    let feeder = std::thread::spawn(move || {
        for f in files {
            // The segment being written now may be cut short mid-packet; FFmpeg resyncs on the next one.
            if let Ok(mut r) = std::fs::File::open(&f) {
                if std::io::copy(&mut r, &mut stdin).is_err() {
                    break;
                }
            }
        }
    });
    let o = child.wait_with_output()?;
    let _ = feeder.join();
    if !o.status.success() {
        anyhow::bail!(
            "saving replay failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(())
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

/// The MPEG-TS segment files already in a replay directory, so a cancelled start removes only the
/// segments it created.
fn segment_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "ts"))
        .collect()
}

/// Short, secret-free target label for per-output perf lines.
fn output_label(target: &Target) -> String {
    match target {
        Target::File { path, .. } => format!("file {}", path.display()),
        Target::Stream { .. } => "stream".to_string(),
        Target::Replay { dir, .. } => format!("replay {}", dir.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_recording_path_inserts_the_suffix_before_the_extension() {
        assert_eq!(
            vertical_recording_path(Path::new("D:/Clips/2026-01-02 03-04-05.mkv")),
            Path::new("D:/Clips/2026-01-02 03-04-05-vertical.mkv")
        );
        // No extension: the suffix still lands on the stem, nothing is dropped.
        assert_eq!(
            vertical_recording_path(Path::new("D:/Clips/recording")),
            Path::new("D:/Clips/recording-vertical")
        );
    }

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

    /// A recorded file is flushed as it is written (M3: a killed encoder must leave the packets it
    /// already produced), while a live stream keeps FFmpeg's default buffering.
    #[test]
    fn file_recordings_flush_packets() {
        let j = build_args(&cfg("libx264", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(j.contains("-flush_packets 1"), "{j}");
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.target = Target::Stream {
            url: "srt://host:9000".into(),
        };
        let j = build_args(&c, &[5000]).join(" ");
        assert!(!j.contains("-flush_packets"), "{j}");
    }

    #[test]
    fn args_ferrous_conversion_pipes_yuv_at_output_size() {
        let j = build_args(&cfg("libx264", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(
            j.contains("-pix_fmt yuv420p -color_range tv -colorspace bt709"),
            "{j}"
        );
        assert!(
            j.contains("-video_size 1280x720 -framerate 60 -i pipe:0"),
            "{j}"
        );
        assert!(!j.contains("scale="), "{j}");
        let j = build_args(&cfg("h264_nvenc", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(j.contains("-pix_fmt nv12"), "{j}");
    }

    fn video_at(base: (u32, u32), out: (u32, u32)) -> VideoSettings {
        VideoSettings {
            base_width: base.0,
            base_height: base.1,
            output_width: out.0,
            output_height: out.1,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        }
    }

    fn video_encoder(name: &str) -> EncoderSettings {
        EncoderSettings {
            encoder: name.into(),
            ..EncoderSettings::recording_default()
        }
    }

    /// P1-1's gate: a scaled output whose encoder takes NV12 is fed by the fused GPU path; every
    /// case that legitimately keeps the BGRA read-back and CPU conversion stays out.
    #[test]
    fn gpu_nv12_gate_selects_scaled_outputs_per_consumer() {
        let base = (3840, 2160);
        let nvenc = video_encoder("h264_nvenc");
        // 4K canvas -> 1080p NV12: the fused pass serves it (this is the change).
        assert!(gpu_nv12_applies(&video_at(base, (1920, 1080)), &nvenc));
        // At the canvas size: unchanged, the old path.
        assert!(gpu_nv12_applies(&video_at(base, base), &nvenc));
        // A software encoder takes I420, which the NV12 pass does not make.
        assert!(!gpu_nv12_applies(
            &video_at(base, (1920, 1080)),
            &video_encoder("libx264")
        ));
        // FFmpeg scales from BGRA itself.
        let mut ffmpeg_side = video_at(base, (1920, 1080));
        ffmpeg_side.conversion = ConversionMode::Ffmpeg;
        assert!(!gpu_nv12_applies(&ffmpeg_side, &nvenc));
        // A CPU renderer has no GPU pass at all.
        let mut cpu = video_at(base, (1920, 1080));
        cpu.renderer = ferrous_core::RendererMode::Cpu;
        assert!(!gpu_nv12_applies(&cpu, &nvenc));
        // Cross-aspect (4:3 out of 16:9) keeps the CPU conversion.
        assert!(!gpu_nv12_applies(&video_at(base, (1440, 1080)), &nvenc));
        // An upscale would add GPU work over the base canvas, which the GPU budget forbids.
        assert!(!gpu_nv12_applies(
            &video_at((1280, 720), (1920, 1080)),
            &nvenc
        ));
        // Even rounding that breaks the aspect (1366x768 out of 1920x1080) also keeps it.
        assert!(!gpu_nv12_applies(
            &video_at((1920, 1080), (1366, 768)),
            &nvenc
        ));
        // An odd canvas side can never be an NV12 canvas.
        assert!(!gpu_nv12_applies(
            &video_at((1920, 1081), (1280, 720)),
            &nvenc
        ));
    }

    /// The fused pass writes one size; a target of another shape is not served by it, and the
    /// converter refuses any frame but its own size (see `Converter::ready_made`).
    #[test]
    fn same_aspect_is_exact_and_proportional() {
        assert!(same_aspect((3840, 2160), (1920, 1080)));
        assert!(same_aspect((1920, 1080), (1280, 720)));
        assert!(!same_aspect((1920, 1080), (1440, 1080)));
        // Even rounding of an odd output size moves the aspect just enough.
        assert!(!same_aspect((1920, 1080), (1366, 768)));
        assert!(!same_aspect((1920, 1080), (0, 0)));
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
            println!("{w}x{h} -> {ow}x{oh} NV12: {ms:.2} ms/frame, pipe {:.1} MB/frame (BGRA would be {:.1})",
                out.len() as f64 / 1e6, (w * h * 4) as f64 / 1e6);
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

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn small_config(path: PathBuf) -> OutputConfig {
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.ffmpeg = "ffmpeg".into();
        c.video = VideoSettings {
            base_width: 320,
            base_height: 180,
            output_width: 320,
            output_height: 180,
            fps: 30,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        };
        c.target = Target::File {
            path,
            format: RecordingFormat::Mkv,
        };
        c
    }

    fn feed(out: &Output, tx: &crossbeam_channel::Sender<AudioChunk>, frames: u32) {
        for _ in 0..frames {
            for _ in 0..2 {
                let _ = tx.send(Arc::new(vec![0f32; 480 * 2]));
            }
            out.push_frame(&VideoFrame::solid(320, 180, [1, 2, 3, 255]));
            std::thread::sleep(Duration::from_millis(33));
        }
    }

    /// The stop report is the completion signal: by the time it exists FFmpeg has flushed, the
    /// bytes are the file's final size, and a second stop returns the same report without touching
    /// the file again.
    #[test]
    fn stop_report_carries_the_final_bytes_and_is_idempotent() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = test_dir("stop-report");
        let path = dir.join("clip.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx]).unwrap();
        let events = out.handle().events();
        feed(&out, &tx, 8);
        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert!(report.frames_written > 0);
        let on_disk = std::fs::metadata(&path).unwrap().len();
        assert_eq!(report.bytes_written, on_disk);
        assert_eq!(out.handle().state().phase, OutputPhase::Stopped);

        // Idempotent: no second finalise, the cached report comes back unchanged.
        let again = out.stop();
        assert!(again.is_ok());
        let again = out.stop_report();
        assert_eq!(again.status, report.status);
        assert_eq!(again.bytes_written, report.bytes_written);
        assert_eq!(again.frames_written, report.frames_written);

        // The terminal event carries the same report the caller got.
        let seen: Vec<_> = events.try_iter().collect();
        assert!(
            seen.iter().any(|e| e.phase == OutputPhase::Running),
            "{seen:?}"
        );
        let terminal = seen.iter().rev().find(|e| e.stop.is_some()).unwrap();
        assert_eq!(terminal.phase, OutputPhase::Stopped);
        assert_eq!(terminal.bytes_written, report.bytes_written);
        drop(out);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A start cancelled before it spawns leaves no child, no thread and no file.
    #[test]
    fn a_cancelled_start_creates_nothing() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = test_dir("cancel-start");
        let path = dir.join("never.mkv");
        let cancel = StartCancel::new();
        cancel.cancel();
        let started = Output::start_cancellable(small_config(path.clone()), vec![], &cancel);
        match started {
            Ok(out) => {
                let _ = out.stop();
                panic!("a cancelled start must not return an output");
            }
            Err(error) => assert!(format!("{error}").contains("cancelled"), "{error}"),
        }
        assert!(!path.exists(), "a cancelled start left a file behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The replay status reports the ring's contents from the directory it already writes, without
    /// a timer: segments appear as FFmpeg cuts them.
    #[test]
    fn replay_status_reports_the_held_segments() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = test_dir("replay-status");
        let ring = dir.join("ring");
        std::fs::create_dir_all(&ring).unwrap();
        let mut c = small_config(dir.join("unused.mkv"));
        c.target = Target::Replay {
            dir: ring.clone(),
            segment_secs: 1,
            count: 8,
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(c, vec![rx]).unwrap();
        feed(&out, &tx, 45);
        std::thread::sleep(Duration::from_millis(400));
        let held = out.handle().replay().expect("a replay output has a ring");
        assert_eq!(held.segment_secs, 1);
        assert_eq!(held.segments_retained, 8);
        assert!(held.segments >= 1, "{held:?}");
        assert_eq!(out.state().phase, OutputPhase::Running);
        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert!(report.bytes_written > 0);
        // Stopped, the segments are closed and their sizes are final: the ring can report them
        // exactly (while it runs, FFmpeg's AVIO buffer may still hold a small segment).
        let held = out.handle().replay().unwrap();
        assert!(held.bytes > 0, "{held:?}");
        assert_eq!(held.bytes, report.bytes_written);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn fake_muxer(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-ffmpeg.cmd");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[cfg(unix)]
    fn fake_muxer(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-ffmpeg.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// ENOSPC at the muxer: the writer's pipe breaks and FFmpeg's "No space left on device" line
    /// arrives about then. The stop must be `StoppedWithError` naming the disk, classified `Disk`
    /// (which `is_recoverable` refuses, so M3 does not spin), and the writer must not keep trying.
    #[test]
    fn a_full_disk_muxer_stops_with_the_disk_error_and_is_not_retried() {
        let dir = test_dir("enospc");
        #[cfg(windows)]
        let fake = fake_muxer(
            &dir,
            "@echo off\r\necho No space left on device 1>&2\r\nexit /b 1\r\n",
        );
        #[cfg(unix)]
        let fake = fake_muxer(&dir, "echo 'No space left on device' >&2\nexit 1\n");
        let mut c = small_config(dir.join("clip.mkv"));
        c.ffmpeg = fake;
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = match Output::start(c, vec![rx]) {
            Ok(out) => out,
            Err(error) => {
                eprintln!("skipping: cannot spawn the fake muxer: {error}");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        feed(&out, &tx, 4);
        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::StoppedWithError, "{report:?}");
        let error = report.error.as_deref().unwrap_or_default();
        assert!(
            error.to_ascii_lowercase().contains("no space left"),
            "the stop must name the disk: {error}"
        );
        let failure = out.failure().expect("the writer recorded a failure");
        assert_eq!(failure.class, FailureClass::Disk, "{failure:?}");
        assert!(
            !crate::recovery::is_recoverable(&failure),
            "a full disk must not be retried: {failure:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A device loss is injected at the exact seam the engine's M2 rebuild uses (`stats`
    /// failure), and separately the writer path is taken through a real FFmpeg. The output must
    /// stop with `Failed` (naming the cause), keep every byte it wrote, leave a decodable partial
    /// file, and start again afterwards.
    #[test]
    fn an_injected_device_loss_keeps_the_bytes_and_the_output_starts_again() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = test_dir("write-failure");
        let path = dir.join("first.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx]).unwrap();
        feed(&out, &tx, 12);
        // The engine's device-loss/rebuild seam: an external component names the failure. The
        // writer must not hang and the report must carry it.
        out.stats.fail_classified(
            FailureClass::Device,
            "injected device loss at the writer seam",
        );
        assert!(!out.is_running(), "a failed output reports not running");
        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::StoppedWithError, "{report:?}");
        let error = report.error.as_deref().unwrap_or_default();
        assert!(error.contains("injected device loss"), "{error}");
        let on_disk = std::fs::metadata(&path).unwrap().len();
        assert!(on_disk > 0, "the partial recording was kept");
        assert_eq!(report.bytes_written, on_disk);
        assert!(report.frames_written > 0);
        // The part written before the failure still decodes: the header was not truncated.
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-frames:v", "1", "-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            decoded.status.success(),
            "partial file did not decode: {}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        // Startable again: a new output records normally after the failure.
        let second = dir.join("second.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let again = Output::start(small_config(second.clone()), vec![rx]).unwrap();
        feed(&again, &tx, 6);
        let clean = again.stop_report();
        assert_eq!(clean.status, StopStatus::Stopped, "{clean:?}");
        assert!(clean.bytes_written > 0);
        assert_eq!(
            clean.bytes_written,
            std::fs::metadata(&second).unwrap().len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The stop report carries the A/V drift a soak can assert: 3 s of 30 fps video with exactly
    /// 1/30 s of audio per frame must stay within a few frames of zero.
    #[test]
    fn stop_report_reports_av_drift() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = test_dir("av-drift");
        let path = dir.join("drift.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path), vec![rx]).unwrap();
        let frames = 90;
        for _ in 0..frames {
            // 1600 stereo sample frames is exactly 1/30 s at 48 kHz.
            let _ = tx.send(Arc::new(vec![0f32; 1600 * 2]));
            out.push_frame(&VideoFrame::solid(320, 180, [1, 2, 3, 255]));
            std::thread::sleep(Duration::from_millis(33));
        }
        // A full queue repays skipped frames; wait for the video timeline to catch up before stop
        // so the test measures drift, not a queue backlog.
        let deadline = Instant::now() + Duration::from_secs(5);
        while out.stats.frames_written.load(Ordering::Relaxed) < frames && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let report = out.stop_report();
        let drift = report.drift_ms.expect("audio and video both ran");
        println!("A/V drift over 3 s at 30 fps: {drift:.1} ms");
        assert!(drift.abs() < 100.0, "A/V drift {drift:.1} ms");
        assert!(report.frames_written >= frames);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop is bounded even when the muxer never exits on its own: FFmpeg is killed after
    /// `STOP_GRACE`, and the writer threads are detached after `STOP_JOIN_GRACE`. The fake muxer
    /// ignores stdin and spins in one process, so the pipe write really is stuck.
    #[test]
    fn stop_is_bounded_when_the_muxer_never_exits() {
        let dir = test_dir("stop-bound");
        #[cfg(windows)]
        let fake = fake_muxer(
            &dir,
            "@echo off\r\necho %* | findstr /c:nullsrc >nul\r\nif not errorlevel 1 exit /b 0\r\n:loop\r\nfor /l %%i in (1,1,2000000) do set \"x=%%i\"\r\ngoto loop\r\n",
        );
        #[cfg(unix)]
        let fake = fake_muxer(
            &dir,
            "case \"$*\" in *nullsrc*) exit 0;; esac\nexec sleep 60\n",
        );
        let mut c = small_config(dir.join("wedged.mkv"));
        c.ffmpeg = fake;
        // Bigger frames so the pipe fills and the writer blocks in write_all.
        c.video = VideoSettings {
            base_width: 1280,
            base_height: 720,
            output_width: 1280,
            output_height: 720,
            fps: 30,
            conversion: ConversionMode::Ffmpeg,
            ..Default::default()
        };
        let out = match Output::start(c, vec![]) {
            Ok(out) => out,
            Err(error) => {
                eprintln!("skipping: cannot spawn the fake muxer: {error}");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        let frame = VideoFrame::solid(1280, 720, [1, 2, 3, 255]);
        for _ in 0..40 {
            out.push_frame(&frame);
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = Instant::now();
        let report = out.stop_report();
        let took = started.elapsed();
        assert!(
            took <= STOP_BOUND + Duration::from_secs(1),
            "stop took {took:?}, bound {STOP_BOUND:?}"
        );
        assert_eq!(report.status, StopStatus::StoppedWithError, "{report:?}");
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("killed"),
            "{:?}",
            report.error
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
