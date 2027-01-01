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

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    join_recording_segments, join_vertical_segments, joined_recording_path, joined_vertical_path,
    recording_segments, vertical_segments, JoinError, JoinOutcome,
};
pub use keyframe::{KeyframeControl, KeyframeOutcome};
pub use lifecycle::{
    gap_note_for, OutputEvent, OutputHandle, OutputPhase, OutputState, ReplayBuffer, StartCancel,
    StopOutcome, StopReport, StopStatus,
};
pub use recovery::{
    is_recoverable, recovered_recording_path, recovery_delay, replay_generation_dir,
    MAX_OUTPUT_RECOVERIES, RECOVERY_DELAYS_SECS,
};
pub use stats::{classify_failure, FailureClass, OutputFailure, OutputStats};

/// One shared audio chunk (float samples).
pub type AudioChunk = Arc<Vec<f32>>;

/// One audio track handed to an output: the mixer's chunks plus the mixer's count of chunks it
/// had to discard for this output because its ~2 s subscriber queue was full.
///
/// The counter is what makes a stall visible after the fact. It does **not** shorten the file:
/// the inputs are wall-clock timestamped and `aresample=async=1` fills the missing span with
/// silence, so the recording keeps time and the loss is audible as a gap. A stop report carries
/// the total as [`StopReport::audio_chunks_dropped`].
pub struct AudioFeed {
    pub rx: Receiver<AudioChunk>,
    /// `None` for a caller that has no counter (a test, or a mixer that does not track drops).
    pub dropped: Option<Arc<AtomicU64>>,
}

impl AudioFeed {
    /// An [`AudioFeed`] with a drop counter, so a stall stays visible after the fact. A caller with
    /// no counter (a test, or a mixer that does not track drops) can use the `From<Receiver>`
    /// conversion instead, which leaves `dropped` as `None`.
    pub fn new(rx: Receiver<AudioChunk>, dropped: Arc<AtomicU64>) -> Self {
        Self {
            rx,
            dropped: Some(dropped),
        }
    }
}

impl From<Receiver<AudioChunk>> for AudioFeed {
    fn from(rx: Receiver<AudioChunk>) -> Self {
        Self { rx, dropped: None }
    }
}

/// Where an output goes: a file, a stream URL, or a segment directory.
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

/// Everything needed to start an output.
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
    /// The mixer tracks (0-based) to include, one audio stream each. An empty `audio_tracks` means
    /// track 0, so this always returns at least one track.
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

/// The path a new recording will be written to: `folder`, a stem from `filename_format`, and the
/// extension for `format`. If a file already exists there, a ` (n)` suffix is added until the path
/// is free, so an existing recording is never overwritten.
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
/// `docs/archive/wip/vertical-record/REPORT.md` for why this convention and not a subfolder or a different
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

/// Set by the engine while the GPU compositor is in use, so outputs know the compositor can hand
/// them finished NV12 and Ferrous need not convert on the CPU (see [`effective_conversion`]).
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

/// Keyframe interval (seconds) a replay encoder may use: the configured interval, **capped at the
/// segment length**, so every segment starts on a keyframe and a saved clip always opens on one.
///
/// The in-process encoder applies the same rule through `ferrous_nvenc`'s replay profile. Keeping it
/// in one function here (and cross-checked against that profile in the tests) is what stopped the
/// two paths drifting: the FFmpeg path used to emit `-g 600` for a 5 s segment, and `-keyint_min`
/// then forbade the keyframes forced at the segment boundaries.
pub fn replay_keyframe_secs(configured_secs: u32, segment_secs: u32) -> u32 {
    configured_secs.max(1).min(segment_secs.max(1))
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

/// What makes this FFmpeg binary a different probe target: its canonical path, size and modification
/// time (the same shape `ferrous_encode::probe::Fingerprint` uses).
///
/// `-thread_queue_size` acceptance is a property of the binary's option parser: one option table
/// decides it for every input (raw video, the wrapped elementary stream and the audio TCP input
/// alike), so the fingerprint alone is the key. Nothing target-dependent is cached under it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct QueueOptFingerprint {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl QueueOptFingerprint {
    fn of(ffmpeg: &Path) -> Self {
        let canonical = std::fs::canonicalize(ffmpeg).unwrap_or_else(|_| ffmpeg.to_path_buf());
        let meta = std::fs::metadata(ffmpeg).ok();
        Self {
            path: canonical,
            len: meta.as_ref().map_or(0, |m| m.len()),
            modified: meta.and_then(|m| m.modified().ok()),
        }
    }
}

/// The process-wide cache: each probed binary's fingerprint and its answer (1 accepted, 2 refused).
///
/// A map, not a single entry: the process normally probes one FFmpeg, but a second binary (a test's
/// fake binary, or an FFmpeg replaced in place) must not evict the first one's answer. With one entry
/// a concurrent probe of a different binary would drop the real answer and a start racing it would
/// build with a guess. The mutex doubles as the single-flight lock: a caller that loses the race
/// waits for the first caller's answer instead of starting a second probe process. Entries are only
/// ever added, so the map stays tiny (one per distinct binary probed this process).
static INPUT_QUEUE_CACHE: Mutex<Vec<(QueueOptFingerprint, u8)>> = Mutex::new(Vec::new());

/// One background probe at a time. An async kick while one is running spawns no second thread.
static INPUT_QUEUE_PROBING: AtomicBool = AtomicBool::new(false);

/// Probe processes spawned in this process, per binary (tests assert the single-flight; nothing
/// else reads it). Keyed by the canonical path so a test can count its own fake binary without
/// concurrent output starts in other tests polluting the count.
#[cfg(test)]
static PROBE_RUNS: Mutex<Vec<(PathBuf, u32)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn count_probe_run(ffmpeg: &Path) {
    let path = QueueOptFingerprint::of(ffmpeg).path;
    let mut runs = PROBE_RUNS.lock();
    match runs.iter_mut().find(|(p, _)| *p == path) {
        Some((_, n)) => *n += 1,
        None => runs.push((path, 1)),
    }
}

#[cfg(test)]
fn probe_runs(ffmpeg: &Path) -> u32 {
    let path = QueueOptFingerprint::of(ffmpeg).path;
    PROBE_RUNS
        .lock()
        .iter()
        .find(|(p, _)| *p == path)
        .map_or(0, |(_, n)| *n)
}

/// The cached answer for this exact binary, or `None` when it has not been probed. Read-only: never
/// spawns and never waits.
fn cached_input_queue_option(ffmpeg: &Path) -> Option<u8> {
    let fingerprint = QueueOptFingerprint::of(ffmpeg);
    let cache = INPUT_QUEUE_CACHE.lock();
    cache
        .iter()
        .find(|(key, _)| *key == fingerprint)
        .map(|(_, value)| *value)
}

/// Kicks the `-thread_queue_size` probe in the background when this binary is not cached yet.
/// **This is the output start path**: it stats the binary and reads one cache entry (one small
/// `metadata` call and a mutex, no process, no wait). The argument builder reads the same cache via
/// [`tqs_for`]; a cold cache keeps the historical "assume accepted" for this start, and a build that
/// refuses the option then fails that start loudly while the next start reads the cached answer. The
/// first start is never delayed by the probe.
fn use_cached_input_queue_option(ffmpeg: &Path) {
    if cached_input_queue_option(ffmpeg).is_none() {
        probe_input_queue_async(ffmpeg);
    }
}

/// Starts the `-thread_queue_size` probe in the background if it is not cached and none is running.
fn probe_input_queue_async(ffmpeg: &Path) {
    if INPUT_QUEUE_PROBING.swap(true, Ordering::AcqRel) {
        return;
    }
    let ffmpeg = ffmpeg.to_path_buf();
    let spawned = thread::Builder::new()
        .name("queue-opt-probe".into())
        .spawn(move || {
            // A panic inside the probe must not leave the single-flight flag set: the next start
            // would then skip the probe forever and keep guessing. Unwind-safe wrapper, then clear.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                probe_input_queue_option(&ffmpeg);
            }));
            INPUT_QUEUE_PROBING.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        INPUT_QUEUE_PROBING.store(false, Ordering::Release);
    }
}

/// Runs the one-off `-thread_queue_size` probe for `ffmpeg` ahead of the first output.
///
/// `Output::start`'s argument builder would otherwise have to guess on a cold process, so the engine
/// calls this once at launch (next to `ferrous_encode::probe_async`):
///
/// ```ignore
/// ferrous_output::prewarm_ffmpeg(&ffmpeg);
/// ```
///
/// The answer is cached per binary fingerprint and single-flight (the cache mutex is held across the
/// one process), so a second call, or several threads calling at once, costs one lock and spawns
/// nothing. It never fails a start: an FFmpeg that cannot be probed keeps the old "assume
/// supported" behaviour, and the output's own launch reports the real problem.
pub fn prewarm_ffmpeg(ffmpeg: &Path) {
    probe_input_queue_option(ffmpeg);
}

/// The tiny FFmpeg invocation that decides whether `-thread_queue_size` is accepted on an input.
fn queue_probe_command(ffmpeg: &Path) -> std::process::Command {
    let mut cmd = ffmpeg::command(ffmpeg);
    cmd.args([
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
    .stderr(Stdio::null());
    cmd
}

/// Newer FFmpeg builds made `-thread_queue_size` a muxer (output) option and refuse it in front of an
/// input ("Error opening input files: Invalid argument"). Asks the given FFmpeg once and remembers,
/// keyed by the binary fingerprint so an update in place is probed again.
fn probe_input_queue_option(ffmpeg: &std::path::Path) {
    let fingerprint = QueueOptFingerprint::of(ffmpeg);
    let mut probed = INPUT_QUEUE_CACHE.lock();
    if probed.iter().any(|(key, _)| *key == fingerprint) {
        return;
    }
    let ok = queue_probe_command(ffmpeg)
        .status()
        .map(|s| s.success())
        // If FFmpeg can't even be probed, keep the old behaviour; launching it reports the real problem.
        .unwrap_or(true);
    #[cfg(test)]
    count_probe_run(ffmpeg);
    let value = if ok { 1 } else { 2 };
    probed.retain(|(key, _)| *key != fingerprint);
    probed.push((fingerprint, value));
    drop(probed);
    if !ok {
        log::info!("this FFmpeg does not accept -thread_queue_size on inputs; leaving it out");
    }
}

/// The `-thread_queue_size` arguments for this FFmpeg binary, resolved from the probe cache keyed by
/// the binary fingerprint, so this read is per-binary and race-free: a concurrent probe of a
/// *different* binary cannot clobber this binary's answer mid-build. A cold cache (no probe yet)
/// keeps the historical "assume accepted" default.
fn tqs_for(ffmpeg: &Path) -> &'static [&'static str] {
    if cached_input_queue_option(ffmpeg) == Some(2) {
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
    // The timeline comes from *when* a frame/block reached FFmpeg, not from how many did. A raw
    // input carries no timestamps, so FFmpeg numbers the packets by count, and every frame the
    // render loop or the writer drops silently shortens the file (and the A/V sync with it). With
    // wall-clock timestamps a dropped frame leaves a hole in the timeline instead. `-fps_mode`
    // then decides what the hole looks like: `cfr` duplicating the last picture (live targets,
    // and the replay ring, which must hold wall-clock seconds) or `vfr` leaving it as a gap
    // (files, where a player holds the last frame and the timestamps stay honest).
    let file_target = matches!(cfg.target, Target::File { .. });
    if let Some(fmt) = encoded {
        // The frames arrive wrapped in a small container that carries their exact timestamps
        // (see `es_mux`); a bare stream has none, and newer FFmpeg then starves the audio input.
        // No wall-clock override here: it would replace the encoder's own B-frame-ordered PTS.
        let container =
            es_mux::EsKind::from_format(fmt).map_or("mpegts", es_mux::EsKind::ffmpeg_format);
        push(&[tqs_for(&cfg.ffmpeg), &["-f", container, "-i", "pipe:0"]].concat());
    } else if converted {
        let (w, h) = encoder_input_size(v);
        let size = format!("{w}x{h}");
        push(
            &[
                tqs_for(&cfg.ffmpeg),
                &[
                    "-use_wallclock_as_timestamps",
                    "1",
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
        push(
            &[
                tqs_for(&cfg.ffmpeg),
                &[
                    "-use_wallclock_as_timestamps",
                    "1",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "bgra",
                ],
            ]
            .concat(),
        );
        push(&["-video_size", &size, "-framerate", &fps, "-i", "pipe:0"]);
    }
    // Inputs 1..: one mixed audio track each. No wall-clock timestamps here: the audio's own
    // contract is "N samples of sound", so the writer keeps the timeline by writing silence for
    // any span the mixer had to drop (see `AudioFeed`). With timestamps from a raw demuxer whose
    // start time FFmpeg cannot know, FFmpeg leaves the track on an absolute clock that does not
    // line up with the video's shifted one; sample counting cannot have that failure.
    for port in audio_ports {
        let audio_url = format!("tcp://127.0.0.1:{port}?listen=1");
        push(
            &[
                tqs_for(&cfg.ffmpeg),
                &["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", &audio_url],
            ]
            .concat(),
        );
    }
    push(&["-map", "0:v"]);
    for i in 0..audio_ports.len() {
        push(&["-map", &format!("{}:a", i + 1)]);
    }
    if !audio_ports.is_empty() {
        // A gap in the audio (a chunk the mixer had to drop because this output was more than
        // ~2 s behind) must stay a gap: `async=1` pads short discontinuities with silence instead
        // of letting the whole track collapse and run ahead of the picture. Without `first_pts`
        // on purpose: the wall-clock origin is what keeps audio and video aligned to each other.
        push(&["-af", "aresample=async=1:min_hard_comp=0.100"]);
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
        // A hole in the wall-clock timeline is duplicated for a live target (services want CFR)
        // and for the replay ring (it holds wall-clock seconds), and left as a gap for a file.
        push(&["-fps_mode", if file_target { "vfr" } else { "cfr" }]);
        let live = matches!(cfg.target, Target::Stream { .. });
        // A replay ring is cut at `segment_secs`, so the GOP must fit inside a segment; otherwise a
        // piece can start mid-GOP and a saved clip opens on a non-keyframe. The in-process encoder
        // already caps its replay GOP at the segment (`Config::replay_defaults_for_segment`); this
        // is the same cap for the FFmpeg-encode path, applied from the one function so the two
        // paths cannot drift again. `-keyint_min` follows it in `args::video_args`, which also
        // lets the `force_key_frames` boundaries below be honoured.
        let mut encoder = cfg.encoder.clone();
        if let Target::Replay { segment_secs, .. } = &cfg.target {
            encoder.keyframe_interval_secs =
                replay_keyframe_secs(encoder.keyframe_interval_secs, *segment_secs);
        }
        a.extend(args::video_args(&encoder, v.fps, live));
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
                // A recording must be readable however it ends. `+faststart` writes the moov only
                // when the muxer closes and then relocates the whole mdat, so a kill during that
                // (the 15 s stop grace is exceeded, the disk stalls, the process is stopped) leaves
                // `moov atom not found` — measured on this box: 3 GB / 10 min at 40 Mbit/s needs
                // ~0.8 s of relocation, and a killed faststart MP4 has no index at all while the
                // same file written fragmented plays to the moment it stopped. The fragmented
                // layout writes the moov up front and a self-contained fragment at every keyframe,
                // so the index cost at stop is constant and a killed file is playable.
                // (`save_replay` keeps `+faststart`: a clip is a separate short muxer run with no
                // stop grace, and an upload-ready index is worth it there.)
                RecordingFormat::Mp4 | RecordingFormat::Mov | RecordingFormat::FragmentedMp4 => {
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
            // A dead socket must fail, not hang: FFmpeg's own I/O timeout (3 s, microseconds)
            // makes a blocked write return an error, so FFmpeg exits and the supervisor
            // reconnects. The writer's `STALL_BOUND` watchdog is the backstop for a muxer that
            // does not honour it. See `STREAM_IO_TIMEOUT` for why 3 s.
            let io_timeout = STREAM_IO_TIMEOUT.as_micros().to_string();
            push(&["-rw_timeout", &io_timeout]);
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
///
/// It has to cover the muxer's trailer, and that is why the recording formats are fragmented (see
/// `build_args_for`): a `+faststart` MP4's trailer relocates the whole mdat, so its cost grows with
/// the file — measured on this box at 0.79 s for a 10-minute 1080p60 40 Mbit/s file (3.0 GB,
/// ≈0.26 s/GB on NVMe), which stays inside this grace here but would not on a 500 MB/s disk for a
/// long recording. Fragmented MP4/MOV write the index up front, so the trailer is a last fragment
/// and this 15 s is a margin rather than a size-dependent threshold; even if it is exceeded and
/// FFmpeg is killed, the file that is left plays up to the moment it stopped.
///
/// A **live stream does not use this**: it has no trailer to finalise, and a dead socket would hold
/// Stop for 15 s. [`STREAM_STOP_GRACE`] is its bound; this 15 s kill stays the file/replay last
/// resort.
#[cfg(not(test))]
const STOP_GRACE: Duration = Duration::from_secs(15);
#[cfg(test)]
const STOP_GRACE: Duration = Duration::from_millis(1500);

/// [`STOP_GRACE`] for a recording. Nobody waits for it: it is finished in the background, and FFmpeg
/// is still at work on what the user wants to keep. A PC that stands still for a while (seen: 20 s, a
/// build server with every core taken) must not cost the last moments of the file. Closing the app
/// does not wait this long; it has a bound of its own ([`STOP_BOUND`]).
#[cfg(not(test))]
const FILE_STOP_GRACE: Duration = Duration::from_secs(60);
#[cfg(test)]
const FILE_STOP_GRACE: Duration = Duration::from_secs(4);

/// FFmpeg's own socket I/O timeout for a live target: how long a blocked network read/write may
/// take before FFmpeg fails it (`-rw_timeout`, microseconds). On this build it is an AVIO option
/// that applies to the output protocol too — verified against the bundled FFmpeg with a local TCP
/// listener that accepts and stops reading: the process exits after ~3.15 s with FFmpeg's I/O error
/// and no kill (see E7 in `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`).
///
/// 3 s is chosen to sit **below** the writer's [`STALL_BOUND`] (5 s), so a hung FFmpeg is normally
/// named by FFmpeg itself ("error writing trailer", the network status) instead of by our watchdog,
/// and above a normal TCP retransmission / Wi-Fi retry burst: a short hiccup is absorbed by the
/// kernel and the stream continues. A stall longer than 3 s ends the stream with FFmpeg's own error,
/// the engine classifies it `Network` and reconnects from the next keyframe (1 s later) — a stalled
/// picture is not a stream that recovers by itself.
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(3);

/// The stop grace for a live stream: the socket timeout plus one second for FFmpeg to report the
/// failed write and exit. This is the **backstop** for a muxer that ignores `-rw_timeout`; the
/// normal dead-connection path is FFmpeg's own timeout, and a healthy stream exits on EOF in
/// milliseconds. Never larger than [`STOP_GRACE`], and deliberately not the 15 s file grace: a
/// stream has no trailer, so waiting that long only delays the reconnect.
const STREAM_STOP_GRACE: Duration = Duration::from_secs(4);

/// The stop grace for a target. A live stream has no trailer to finalise, so it is bounded by its
/// socket timeout. A recording gets [`FILE_STOP_GRACE`]; a replay ring is thrown away and keeps
/// [`STOP_GRACE`].
fn stop_grace_for(target: &Target) -> Duration {
    match target {
        Target::Stream { .. } => STREAM_STOP_GRACE,
        Target::File { .. } => FILE_STOP_GRACE,
        Target::Replay { .. } => STOP_GRACE,
    }
}

/// How long Stop then waits for its writer threads to notice a killed FFmpeg before detaching
/// them. A thread stuck inside an OS call the kill did not unblock must not make Stop unbounded.
#[cfg(not(test))]
const STOP_JOIN_GRACE: Duration = Duration::from_secs(2);
#[cfg(test)]
const STOP_JOIN_GRACE: Duration = Duration::from_millis(500);

/// How long a **live** output's video write may stay in flight before the output is treated as
/// disconnected. FFmpeg reads raw frames from a pipe and blocks writing its socket; when the
/// socket dies silently (no RST) both sides wait forever and `write_all` never returns, so the
/// output used to sit "live" with nothing leaving the machine. FFmpeg's own `-rw_timeout`
/// (`build_args_for`, 3 s) normally fails the write first and names the network error; this is the
/// backstop for a muxer that is stuck without honouring it. On expiry the child is killed (which
/// unblocks the pipe), the failure is recorded as `Network`, and the supervisor reconnects.
pub const STALL_BOUND: Duration = Duration::from_secs(5);

/// How often the stall watchdog looks at the writer's progress.
const STALL_POLL: Duration = Duration::from_millis(250);

/// The worst case a stop can take: FFmpeg's flush grace plus the thread join grace. Only a recording
/// stopped in the background may take longer ([`FILE_STOP_GRACE`]). A caller that
/// needs a hard deadline (a UI progress dialog, an ABI worker) may block slightly longer for the
/// final `wait`, but not by a meaningful amount.
#[cfg(not(test))]
pub const STOP_BOUND: Duration = Duration::from_secs(17);
/// Worst case a stop may take (17 s in production, 2 s in tests).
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
    /// The packet's bytes, shared with the encoder's fan-out. Building one from a packet is a
    /// refcount clone (`OwnedPacket::data_arc`), not a copy: the bytes exist once no matter how many
    /// outputs are attached, and stay alive until the last of them (and the hub) drops them.
    pub data: std::sync::Arc<[u8]>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
    /// When the picture was taken. The output starts its sound at the first one's moment.
    pub taken: Instant,
}

/// A packet waiting in the output queue plus its B11 "packet ready" timestamp.
struct QueuedPacket {
    packet: EncodedFrame,
    ready: Instant,
}

/// Hands compressed video to an output started with `Output::start_encoded`. Cheap to clone.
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

/// Where a track's sound begins against the picture, in 48 kHz samples: silence to put in front of it
/// when it starts later (positive), or sound to leave out when it starts earlier (negative). At most
/// ten seconds either way.
///
/// Both count from the output's start.
fn sound_offset(sound_at_secs: f64, video_at_us: i64) -> i64 {
    const MAX: i64 = 10 * 48_000;
    let late = sound_at_secs - video_at_us as f64 / 1_000_000.0;
    ((late * 48_000.0).round() as i64).clamp(-MAX, MAX)
}

/// Shortens `chunks` (48 kHz stereo) to their first `samples` samples.
fn keep_first(chunks: &mut Vec<AudioChunk>, samples: usize) {
    let mut left = samples * 2;
    chunks.retain_mut(|chunk| {
        if chunk.len() > left {
            *chunk = Arc::new(chunk[..left].to_vec());
        }
        left -= chunk.len();
        !chunk.is_empty()
    });
}

/// Writes `chunks` × 10 ms of stereo silence to an output's audio input, in bounded batches. The
/// sample count is the audio timeline: silence written here advances it exactly as real chunks do,
/// which is what keeps a gap from shortening the track. False on a socket error.
fn write_silence(sock: &mut TcpStream, chunks: u64, silence: &[u8]) -> bool {
    let mut left = chunks;
    while left > 0 {
        let batch = left.min(200);
        for _ in 0..batch {
            if sock.write_all(silence).is_err() {
                return false;
            }
        }
        left -= batch;
        thread::yield_now();
    }
    true
}

/// Free bytes on the volume holding `path` (a file that does not exist yet falls back to its
/// nearest parent). `None` when it cannot be read: a message then omits the figure instead of
/// inventing one.
#[cfg(windows)]
fn free_bytes_on(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_for_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let mut dir = path;
    while !dir.is_dir() {
        dir = dir.parent()?;
    }
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the three out-pointers point at
    // initialised locals. Passing a directory path is the documented contract.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn free_bytes_on(_path: &Path) -> Option<u64> {
    None
}

/// `1.2 GB`, `812 MB`, `0 B`: a figure the user can act on, not a byte count.
fn format_bytes(bytes: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("TB", 1_000_000_000_000),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
        ("kB", 1_000),
    ];
    for (unit, size) in UNITS {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64);
        }
    }
    format!("{bytes} B")
}

/// How often the disk guard looks at the recording volume.
const LOW_SPACE_POLL: Duration = Duration::from_secs(2);

/// How much room a recording must leave before it is stopped so FFmpeg can still write its
/// trailer. Without this a full volume loses the trailer and leaves a file with no duration/index;
/// stopping 16 MB early (a second or two of a 40 Mbit/s stream) lets the muxer finalise properly.
const LOW_SPACE_FLOOR: u64 = 16 * 1024 * 1024;

/// The user-facing stop message: FFmpeg's own text plus what the user can act on.
///
/// A full volume's message names the target and the free space (FFmpeg only says "No space left on
/// device"), and a session-limit stop carries the hint to run fewer outputs. Device, network,
/// encoder and unknown failures are passed through unchanged.
fn describe_failure(message: &str, class: Option<FailureClass>, target: &Target) -> String {
    match class {
        Some(FailureClass::Disk) => {
            let path = match target {
                Target::File { path, .. } => Some(path.clone()),
                Target::Replay { dir, .. } => Some(dir.clone()),
                Target::Stream { .. } => None,
            };
            let Some(path) = path else {
                return message.to_string();
            };
            let free = free_bytes_on(&path)
                .map(format_bytes)
                .unwrap_or_else(|| "unknown".into());
            let shown = path.display().to_string();
            if message.contains(&shown) {
                format!("{message} — {free} free")
            } else {
                format!("{message} — {shown} ({free} free)")
            }
        }
        Some(FailureClass::SessionLimit) => format!(
            "{message} — NVENC session limit reached: {}",
            ferrous_nvenc::SESSION_LIMIT_HINT
        ),
        _ => message.to_string(),
    }
}

/// How a stop actually ended, for the stop line. `SocketTimeout` is the normal dead-stream path
/// (FFmpeg's `-rw_timeout` fails the blocked write); `Killed` is our last resort for a muxer that
/// did not exit inside its grace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopEnding {
    /// FFmpeg exited on its own (a clean stream EOF, or a file finalise).
    Exited,
    /// A live stream's socket was dead and FFmpeg's I/O timeout ended it; no kill was needed.
    SocketTimeout,
    /// The muxer did not finish inside its stop grace and was killed.
    Killed,
}

impl StopEnding {
    fn as_str(self) -> &'static str {
        match self {
            Self::Exited => "exited",
            Self::SocketTimeout => "socket-timeout",
            Self::Killed => "killed",
        }
    }
}

/// The one line a finished output logs: the stop's numbers, how it ended, and — when the muxer lost
/// packets — the honest sentence naming the gap and how it differs from the low-space stop (E4).
///
/// The two disk failures read differently on purpose:
/// * a **low-space stop** is the disk guard: `status=stopped-with-error`, a `disk` failure naming
///   the free space, logged separately as `output: … free on the recording volume; stopping so the
///   file can be finalised`;
/// * a **gapped stop** is this line: `status=stopped`, `packets_dropped=N` and the gap sentence —
///   the volume/connection accepted everything, the muxer was too slow, and the file is kept.
///
/// `ended=socket-timeout` vs `ended=killed` is the other distinction the user needs (E7): a dead
/// stream is normally named by FFmpeg's own `-rw_timeout` (seconds), and the kill stays the last
/// resort for a muxer that ignores it.
///
/// Kept as a pure function so the wording (which the user acts on) is asserted by a test.
fn stop_log_line(
    output_label: &str,
    report: &StopReport,
    skipped: u64,
    ending: StopEnding,
) -> String {
    let drift = report
        .drift_ms
        .map(|ms| format!("{ms:.1}ms"))
        .unwrap_or_else(|| "n/a".into());
    let mut line = format!(
        "output stop: {output_label} status={} outcome={} ended={} bytes={} frames={} skipped={skipped} elapsed={:.2}s drift={drift} audio_drops={} packets_dropped={}",
        report.status.as_str(),
        report.outcome().as_str(),
        ending.as_str(),
        report.bytes_written,
        report.frames_written,
        report.elapsed.as_secs_f64(),
        report.audio_chunks_dropped,
        report.packets_dropped,
    );
    if ending == StopEnding::SocketTimeout {
        line.push_str(&format!(
            " — the stream's network I/O ended it (FFmpeg -rw_timeout {} ms bounds a blocked \
             socket); the connection was dead, so Stop did not wait out the kill.",
            STREAM_IO_TIMEOUT.as_millis()
        ));
    } else if ending == StopEnding::Killed {
        line.push_str(
            " — the muxer did not finish inside its stop grace and was killed (last resort).",
        );
    }
    if let Some(note) = &report.gap_note {
        line.push_str(&format!(
            " — {note}. This is not the low-space stop (that one stops with a `disk` error before \
             the volume is full); nothing was truncated or deleted."
        ));
    }
    line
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
    pub stats: Arc<OutputStats>,
    /// Frame rate the video input is timestamped at (the A/V drift fallback for a one-frame output).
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
    /// Stops the live-output stall watchdog (it also exits when the output stops running).
    watch_stop: Arc<AtomicBool>,
    /// Stops the low-disk guard (files only).
    disk_stop: Arc<AtomicBool>,
    pub target: Target,
    started: Instant,
}

impl Output {
    /// The video arrives already compressed (Ferrous encodes on the GPU itself) and FFmpeg only
    /// writes it out. `false`: FFmpeg receives raw frames and does the encoding.
    pub fn is_encoded_input(&self) -> bool {
        self.encoded
    }

    /// `audio` holds one feed per entry in `cfg.tracks()` (see [`AudioFeed`]).
    pub fn start(cfg: OutputConfig, audio: Vec<AudioFeed>) -> anyhow::Result<Self> {
        Self::start_with(cfg, audio, None, None)
    }

    /// [`start`](Self::start) with a token that aborts a start still preparing.
    ///
    /// The token is checked before FFmpeg is probed, before it is spawned and once more immediately
    /// after: a cancellation after the spawn kills the muxer, waits for it and removes the partial
    /// recording, so the caller can treat `Err` as "nothing was left behind".
    pub fn start_cancellable(
        cfg: OutputConfig,
        audio: Vec<AudioFeed>,
        cancel: &StartCancel,
    ) -> anyhow::Result<Self> {
        Self::start_with(cfg, audio, None, Some(cancel))
    }

    /// `start_encoded` with a handle to the external encoder's existing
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
        audio: Vec<AudioFeed>,
        format: &str,
        keyframe: Option<Arc<dyn KeyframeControl>>,
    ) -> anyhow::Result<(Self, PacketSink)> {
        Self::start_encoded_with_keyframe_cancellable(cfg, audio, format, keyframe, None)
    }

    /// [`start_encoded_with_keyframe`](Self::start_encoded_with_keyframe) with a start token.
    pub fn start_encoded_with_keyframe_cancellable(
        cfg: OutputConfig,
        audio: Vec<AudioFeed>,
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
        audio: Vec<AudioFeed>,
        encoded: Option<&str>,
        cancel: Option<&StartCancel>,
    ) -> anyhow::Result<Self> {
        let cancelled = |cancel: Option<&StartCancel>| cancel.is_some_and(|c| c.is_cancelled());
        if cancelled(cancel) {
            anyhow::bail!("the start was cancelled");
        }
        let mut ports = Vec::new();
        {
            // All held until the last one is chosen, so no two tracks get the same.
            let mut held = Vec::new();
            for _ in 0..audio.len() {
                let l = TcpListener::bind("127.0.0.1:0")?;
                ports.push(l.local_addr()?.port());
                held.push(l);
            }
        }
        use_cached_input_queue_option(&cfg.ffmpeg);
        if cancelled(cancel) {
            anyhow::bail!("the start was cancelled");
        }
        let argv = build_args_for(&cfg, &ports, encoded);
        log::info!("ffmpeg {}", redact(&argv).join(" "));
        Self::start_child(cfg, audio, encoded, cancel, argv, ports)
    }

    /// Spawns FFmpeg with `argv` and starts the writer threads. Split from [`Self::start_with`] so a
    /// test can give the output a muxer command of its own (a process that never reads its input)
    /// and watch the stall path act on it.
    fn start_child(
        cfg: OutputConfig,
        audio: Vec<AudioFeed>,
        encoded: Option<&str>,
        cancel: Option<&StartCancel>,
        argv: Vec<String>,
        ports: Vec<u16>,
    ) -> anyhow::Result<Self> {
        let cancelled = |cancel: Option<&StartCancel>| cancel.is_some_and(|c| c.is_cancelled());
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
        let stdin = child.stdin.take().expect("stdin piped");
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
        let es = encoded
            .and_then(es_mux::EsKind::from_format)
            .map(|k| es_mux::EsMux::new(k, cfg.video.fps, encoder_input_size(&cfg.video)));
        let es_buf = Vec::new();
        let video_closed = Arc::new(AtomicBool::new(false));
        let closed = video_closed.clone();

        let video_thread = spawn_video_writer(
            stats.clone(),
            handle.clone(),
            started,
            video_rx,
            closed,
            es,
            es_buf,
            stdin,
            convert,
            convert_size,
            convert_layout,
            base_size,
            stalled,
            perf_log,
            label,
        )?;

        // One writer per track: FFmpeg probes input N (reading data) before it
        // listens on input N+1, so tracks must connect and send independently.
        let mut audio_threads = Vec::new();
        for (index, (port, feed)) in ports.iter().copied().zip(audio).enumerate() {
            // Every track carries the same mixer timeline; one of them is enough for A/V drift.
            audio_threads.push(spawn_audio_writer(
                port,
                feed,
                audio_stop.clone(),
                stats.clone(),
                handle.clone(),
                child.clone(),
                started,
                index == 0,
            )?);
        }

        // The stall watchdog: only a live output needs it (a file's writer is bounded by Stop and a
        // dead disk surfaces as an error). It watches the writer's in-flight write, not the render
        // loop, and turns "blocked forever" into a failure the supervisor can act on.
        let watch_stop = Arc::new(AtomicBool::new(false));
        let watcher = if matches!(cfg.target, Target::Stream { .. }) {
            Some(spawn_stall_watchdog(
                stats.clone(),
                child.clone(),
                handle.clone(),
                watch_stop.clone(),
                started,
            )?)
        } else {
            None
        };

        // A recording that fills its volume must stop *before* the volume is full, so FFmpeg can
        // still write the trailer/index; otherwise the file keeps its data but loses its duration
        // and duration/index (measured: a 53 MB matroska on a full VHD reported `duration=0`).
        // Files only: a stream has no volume and a replay ring is disposable.
        let disk_stop = Arc::new(AtomicBool::new(false));
        let disk_guard = match &cfg.target {
            Target::File { path, .. } => {
                let path = path.clone();
                Some(spawn_disk_guard(
                    stats.clone(),
                    handle.clone(),
                    video_closed.clone(),
                    audio_stop.clone(),
                    disk_stop.clone(),
                    path,
                )?)
            }
            _ => None,
        };

        let log_thread = spawn_stderr_logger(stats.clone(), stderr)?;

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
            stats,
            fps: cfg.video.fps.max(1),
            handle,
            stop_lock: Mutex::new(()),
            keyframes,
            child,
            audio_stop,
            watch_stop,
            disk_stop,
            threads: Mutex::new(Some({
                let mut t = vec![video_thread, log_thread];
                t.extend(audio_threads);
                t.extend(watcher);
                t.extend(disk_guard);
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
                // The timeline is wall-clock, so a dropped frame is a gap in the picture, not a
                // shorter recording; the counter is what tells a soak the output fell behind.
                self.stats.frames_skipped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Fills a gap in the picture with `frame` (the last one published), for a stretch where the
    /// compositor could not produce any (a GPU device rebuild, M2 stage 3).
    ///
    /// The frame goes through the normal queue once; `count` is kept for the caller's API but no
    /// longer means "write this many copies". With wall-clock input timestamps FFmpeg holds the
    /// last picture for as long as the next frame takes to arrive, so duplicating it would only
    /// stamp the same instant again. No effect on an output fed compressed packets (a GPU encoder
    /// restarts instead) or when the queue is full (the next real frame follows at once).
    pub fn repeat_frame(&self, frame: &VideoFrame, count: u32) {
        if self.encoded || count == 0 {
            return;
        }
        let Some(tx) = &self.video_tx else { return };
        let _ = tx.try_send(VideoIn::Frame(frame.clone()));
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

    /// Ends the sound now, with what was heard up to this moment, while pictures may still come.
    /// For a stop that waits for a GPU encoder's last pictures before [`Self::stop_report`].
    pub fn end_sound(&self) {
        self.stats.end_sound();
        self.audio_stop.store(true, Ordering::Relaxed);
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

    /// The process id of the FFmpeg child this output drives.
    pub fn pid(&self) -> u32 {
        self.child.lock().id()
    }

    /// How long this output has been running.
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Stops gracefully: closes both inputs so FFmpeg flushes and finalises,
    /// then waits for it as long as [`stop_grace_for`] says before killing it. The `anyhow` result is the same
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
        // E7: a live stream's stop is bounded by FFmpeg's socket timeout, not by the 15 s file
        // finalise grace. (The failure class decides how the log names it; see `ending` below.)
        let is_stream = matches!(self.target, Target::Stream { .. });
        self.video_closed.store(true, Ordering::Relaxed);
        self.stats.end_sound();
        self.audio_stop.store(true, Ordering::Relaxed);
        self.watch_stop.store(true, Ordering::Relaxed);
        self.disk_stop.store(true, Ordering::Relaxed);
        let threads = self.threads.lock().take().unwrap_or_default();
        let stop_started = Instant::now();
        // A live stream has no trailer to finalise, so it gets the socket bound; a file/replay keeps
        // a finalise grace (see `stop_grace_for`).
        let grace = stop_grace_for(&self.target);
        let deadline = stop_started + grace;
        let hard_deadline = deadline + STOP_JOIN_GRACE;
        let killed_error = || {
            if is_stream {
                format!(
                    "the stream did not close within {} ms (socket timeout {} ms); FFmpeg was \
                     killed as a last resort",
                    grace.as_millis(),
                    STREAM_IO_TIMEOUT.as_millis()
                )
            } else {
                "FFmpeg didn't finish in time and was killed".to_string()
            }
        };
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
            error = Some(killed_error());
        } else {
            loop {
                let mut child = self.child.lock();
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if !status.success() {
                            // A writer thread usually knows *why* (a broken pipe, a stalled
                            // connection); its message already carries FFmpeg's own last line.
                            // Lead with that and keep the exit status, instead of replacing the
                            // cause with "FFmpeg exited with …".
                            error = Some(match self.stats.failure() {
                                Some(failure) => {
                                    format!("{} (FFmpeg exited with {status})", failure.message)
                                }
                                None => format!(
                                    "FFmpeg exited with {status}: {}",
                                    self.stats.last_error()
                                ),
                            });
                        }
                        break;
                    }
                    Ok(None) if Instant::now() > deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        killed = true;
                        error = Some(killed_error());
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
        // E7: what ended the output, in the user's terms. `killed` is our backstop; otherwise a
        // live stream that failed as `Network` was ended by its socket (FFmpeg's `-rw_timeout`
        // bounds a blocked write), and everything else simply exited. A healthy stream has no
        // failure, so a stop that merely lands mid-write stays `Exited`.
        let ending = if killed {
            StopEnding::Killed
        } else if is_stream && self.stats.failure_class() == Some(FailureClass::Network) {
            StopEnding::SocketTimeout
        } else {
            StopEnding::Exited
        };
        self.stats.running.store(false, Ordering::Relaxed);
        // A failure a writer thread recorded (a pipe that broke mid-recording) still makes the
        // finalise a failure even when FFmpeg itself then exited cleanly.
        if error.is_none() {
            error = self.stats.failure().map(|failure| failure.message);
        }
        // Make the two "nothing to retry" failures name the thing the user can act on. FFmpeg's
        // own line says `No space left on device` without saying which volume, and the driver
        // reports the session limit as out-of-memory. Both are already classes (see
        // `classify_failure`); this only adds the actionable half of the sentence.
        if let Some(message) = error.as_mut() {
            *message = describe_failure(message, self.stats.failure_class(), &self.target);
        }
        // E7: name *how* a dead stream was ended. FFmpeg's own text for a timed-out socket is just
        // an errno ("Error number -138 occurred"), which says nothing a user can act on; the note
        // names the mechanism, the value, and that no kill was involved.
        if ending == StopEnding::SocketTimeout {
            let note = format!(
                "the stream's network I/O ended it (FFmpeg -rw_timeout {} ms bounds a blocked \
                 socket); the connection was dead, so the stop did not wait out the kill",
                STREAM_IO_TIMEOUT.as_millis()
            );
            error = Some(match error.take() {
                Some(existing) => format!("{existing} — {note}"),
                None => note,
            });
        }
        let frames_written = self.stats.frames_written.load(Ordering::Relaxed);
        // E4: the drain publishes the consumer's drop count before the stop path is released, so by
        // here it is the whole count. Read once, use it for the status, the report and the log.
        let packets_dropped = self.stats.packets_dropped.load(Ordering::Relaxed);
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
            audio_chunks_dropped: self.stats.audio_chunks_dropped.load(Ordering::Relaxed),
            packets_dropped,
            gap_note: (packets_dropped > 0).then(|| gap_note_for(&self.target, packets_dropped)),
            error,
        };
        // One line per finished output: the numbers a soak (or a support log) needs to tell "the
        // file is right" from "the file is right but the output could not keep up". The label is
        // the target (`file <path>` / `stream` / `replay <dir>`), never a URL, so no key leaks.
        log::info!(
            "{}",
            stop_log_line(
                &output_label(&self.target),
                &report,
                self.stats.frames_skipped.load(Ordering::Relaxed),
                ending,
            )
        );
        self.handle.finished(&report);
        report
    }
}

/// The output's video writer: BGRA frames (or encoded packets) go into FFmpeg's stdin pipe,
/// one picture at a time, and every write is timed. Split from [`Output::start_child`] so the
/// thread bodies are each a plain function with explicit arguments; the bodies are unchanged.
#[allow(clippy::too_many_arguments)]
fn spawn_video_writer(
    stats: Arc<OutputStats>,
    life: OutputHandle,
    started_at: Instant,
    video_rx: Receiver<VideoIn>,
    closed: Arc<AtomicBool>,
    mut es: Option<es_mux::EsMux>,
    mut es_buf: Vec<u8>,
    mut stdin: ChildStdin,
    convert: bool,
    convert_size: (u32, u32),
    convert_layout: convert::YuvLayout,
    base_size: (u32, u32),
    stalled: FailureClass,
    perf_log: bool,
    label: String,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("output-video".into()).spawn(move || {
        let mut yuv = Vec::new();
        let mut converted: Option<Arc<Vec<u8>>> = None;
        // Built from the first frame's size (the compose size); rebuilt if it changes.
        let mut converter: Option<((u32, u32), convert::Converter)> = None;
        let mut last_perf = Instant::now();
        // When the first frame went into FFmpeg: the video timeline's origin for the A/V
        // drift, so a stalled stretch counts as time instead of shortening the picture.
        let mut first_write: Option<Instant> = None;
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
                    // The packet's own times, whenever it arrives: the encoder's frame numbers
                    // follow the render clock, which skips the frames a stall missed, so a real
                    // hole is in them already. Adding the wait as well counted it twice, and every
                    // late picture left the video behind the sound for good.
                    let (pts, dts) = (p.pts, p.dts);
                    es_buf.clear();
                    match es.as_mut() {
                        Some(m) => m.frame(&p.data, pts, dts, p.keyframe, &mut es_buf),
                        None => es_buf.extend_from_slice(&p.data),
                    }
                    stats.write_in_flight.store(true, Ordering::Relaxed);
                    let written = stdin.write_all(&es_buf);
                    stats.write_in_flight.store(false, Ordering::Relaxed);
                    if written.is_err() {
                        stats.fail_classified(
                            stalled,
                            "FFmpeg stopped accepting video",
                        );
                        life.failed();
                        break;
                    }
                    stats
                        .last_write_us
                        .store(started_at.elapsed().as_micros() as u64, Ordering::Relaxed);
                    stats.record_mux_wait(ready.elapsed());
                    stats.record_video_pts(pts);
                    stats.frames_written.fetch_add(1, Ordering::Relaxed);
                    stats.bytes_piped.fetch_add(p.data.len() as u64, Ordering::Relaxed);
                    stats.record_first_video(p.taken, started_at);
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
            stats.write_in_flight.store(true, Ordering::Relaxed);
            let written = stdin.write_all(bytes);
            stats.write_in_flight.store(false, Ordering::Relaxed);
            stats.record_encode_submit(submitting.elapsed());
            if written.is_err() {
                stats.fail_classified(stalled, "FFmpeg stopped accepting video");
                life.failed();
                break;
            }
            stats
                .last_write_us
                .store(started_at.elapsed().as_micros() as u64, Ordering::Relaxed);
            stats.frames_written.fetch_add(1, Ordering::Relaxed);
            stats.bytes_piped.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            // The audio's timeline starts where the picture's does: record the first frame's offset
            // so the audio writer can prepend the matching lead silence (mirrors the packet path).
            match first_write {
                Some(t) => stats.record_video_span(t.elapsed()),
                None => {
                    let now = Instant::now();
                    first_write = Some(now);
                    stats.record_first_video(now, started_at);
                }
            }
            life.started();
            // No `owed` repayment here any more: the timeline comes from when a frame
            // arrived (`-use_wallclock_as_timestamps`), so writing the same picture again
            // back-to-back cannot make the recording longer - it only stamps duplicate
            // timestamps that vfr/cfr then drop. A stall is already a gap, and FFmpeg
            // holds the last picture across it.
        }
        drop(stdin); // EOF -> FFmpeg finalises the file
    })
}

/// One audio track's writer: connects to FFmpeg's loopback input, writes the track's chunks,
/// and fills spans the mixer dropped with silence so the recording keeps its length. Called
/// once per track; the first track also carries the A/V drift counter. Split from
/// [`Output::start_child`]; the body is unchanged.
#[allow(clippy::too_many_arguments)]
fn spawn_audio_writer(
    port: u16,
    feed: AudioFeed,
    stop: Arc<AtomicBool>,
    stats: Arc<OutputStats>,
    life: OutputHandle,
    child: Arc<Mutex<Child>>,
    started_at: Instant,
    drift_track: bool,
) -> std::io::Result<JoinHandle<()>> {
    let AudioFeed { rx, dropped } = feed;
    thread::Builder::new()
        .name("output-audio".into())
        .spawn(move || {
            // Copy the mixer's count of chunks it had to discard for this output into the
            // stats, so the stop report can carry it. One relaxed load per write.
            let sync_drops = || {
                if let Some(d) = &dropped {
                    stats
                        .audio_chunks_dropped
                        .store(d.load(Ordering::Relaxed), Ordering::Relaxed);
                }
            };
            let deadline = Instant::now() + Duration::from_secs(15);
            // A swamped PC can take longer than that just to start FFmpeg. Giving up on one that is
            // still running ended the recording, and so did every restart after it.
            let slow_deadline = Instant::now() + Duration::from_secs(60);
            // FFmpeg opens this input only after it has read the start of the video, which can take
            // seconds. Keep the audio from that wait (instead of letting the mixer drop it) so the
            // sound starts with the first picture rather than seconds ahead of it.
            let mut early: Vec<AudioChunk> = Vec::new();
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            // When this sound began, in seconds from the output's start. Each look gives the time
            // now less the sound that is waiting, which is late by what is not in a chunk yet; the
            // earliest answer is the right one. Nothing after Stop belongs in the file.
            let mut sound_at = f64::INFINITY;
            let mut queued = 0u64;
            let mut ended = false;
            let mut listen = |early: &mut Vec<AudioChunk>, sound_at: &mut f64| -> bool {
                if !ended {
                    ended = stop.load(Ordering::Relaxed);
                    for chunk in rx.try_iter() {
                        // Counted in samples: chunks differ in length. 48 kHz stereo (the contract).
                        queued += (chunk.len() / 2) as u64;
                        early.push(chunk);
                    }
                    let waiting = queued as f64 / 48_000.0;
                    *sound_at = sound_at.min(started_at.elapsed().as_secs_f64() - waiting);
                }
                ended
            };
            let mut sock = loop {
                let stopping = listen(&mut early, &mut sound_at);
                let alive = || child.lock().try_wait().is_ok_and(|status| status.is_none());
                let retry = if stopping {
                    // Stop came before FFmpeg opened this input, which takes it up to five seconds
                    // of video: a short recording. Its sound is all in `early`, so keep trying
                    // while FFmpeg runs. The end of the video makes it open this input at once, and
                    // the stop ends a stuck one.
                    alive()
                } else {
                    let now = Instant::now();
                    now < deadline || (now < slow_deadline && alive())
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
                        sync_drops();
                        return;
                    }
                }
            };
            let _ = sock.set_nodelay(true);
            let mut bytes = Vec::with_capacity(480 * 2 * 4);
            let silence = vec![0u8; 480 * 2 * 4];
            // The sound's timeline starts where the picture's does: at the moment the first picture
            // was taken. Sound from before it is left out, and sound that starts after it gets
            // silence in front. FFmpeg opens this input once it has read the first picture, so
            // that moment is known by now, or within a blink.
            let known_by = Instant::now() + Duration::from_millis(500);
            while stats.first_video_offset_us().is_none()
                && !stop.load(Ordering::Relaxed)
                && Instant::now() < known_by
            {
                thread::sleep(Duration::from_millis(1));
            }
            let short = listen(&mut early, &mut sound_at);
            if let Some(stopped) = stats.sound_ended().filter(|_| short) {
                // A try to connect takes up to a quarter of a second, so what was collected last
                // can go on past the moment of the stop.
                let heard = stopped.saturating_duration_since(started_at).as_secs_f64() - sound_at;
                keep_first(&mut early, (heard.max(0.0) * 48_000.0).round() as usize);
            }
            let offset = stats
                .first_video_offset_us()
                .map_or(0, |at| sound_offset(sound_at, at));
            let mut cut = offset.min(0).unsigned_abs() as usize;
            let lead = offset.max(0) as usize;
            if lead > 0 {
                if !write_silence(&mut sock, (lead / 480) as u64, &silence)
                    || sock.write_all(&silence[..lead % 480 * 8]).is_err()
                {
                    return;
                }
                if drift_track {
                    stats.record_audio_frames(lead as u64);
                }
            }
            // One chunk, less what belongs before the first picture. False when FFmpeg is gone.
            let mut write_chunk = |sock: &mut TcpStream, chunk: &[f32]| -> bool {
                let skip = cut.min(chunk.len() / 2);
                cut -= skip;
                let chunk = &chunk[skip * 2..];
                bytes.clear();
                for s in chunk {
                    bytes.extend_from_slice(&s.to_le_bytes());
                }
                if sock.write_all(&bytes).is_err() {
                    log::error!("audio output: FFmpeg stopped accepting audio");
                    stats.fail_classified(FailureClass::Unknown, "FFmpeg stopped accepting audio");
                    return false;
                }
                if drift_track {
                    stats.record_audio_frames((chunk.len() / 2) as u64);
                }
                sync_drops();
                true
            };
            // Chunks of silence written for spans the mixer had to drop, and the mixer's
            // count of them (read through `dropped`). A stall of the muxer fills this
            // output's subscriber queue; the mixer discards what does not fit and counts
            // it. Once this writer has caught up with the live edge (`rx` empty), the lost
            // span belongs exactly here in the timeline, so it is written as silence
            // instead of the track silently getting shorter.
            let mut filled: u64 = 0;
            let fill_gap = |sock: &mut TcpStream, filled: &mut u64| -> bool {
                let Some(d) = &dropped else {
                    return true;
                };
                let lost = d.load(Ordering::Relaxed);
                if lost <= *filled {
                    return true;
                }
                let add = lost - *filled;
                *filled = lost;
                sync_drops();
                if !write_silence(sock, add, &silence) {
                    log::error!("audio output: FFmpeg stopped accepting audio");
                    stats.fail_classified(FailureClass::Unknown, "FFmpeg stopped accepting audio");
                    return false;
                }
                if drift_track {
                    stats.record_audio_frames(add * 480);
                }
                true
            };
            for chunk in early.drain(..) {
                if !write_chunk(&mut sock, &chunk) {
                    return;
                }
            }
            if !fill_gap(&mut sock, &mut filled) {
                return;
            }
            if short {
                // Stop came before the input opened: that was all of it.
                let _ = sock.shutdown(Shutdown::Both);
                return;
            }
            while !stop.load(Ordering::Relaxed) {
                let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) else {
                    // Nothing arrived: if the mixer dropped while this writer was blocked,
                    // the writer has caught up with the live edge and the hole is here.
                    if !fill_gap(&mut sock, &mut filled) {
                        break;
                    }
                    continue;
                };
                if !write_chunk(&mut sock, &chunk) {
                    break;
                }
                // Caught up with the live edge: a loss recorded by the mixer belongs right
                // here, before the next chunk, so the track keeps its length.
                if rx.is_empty() && !fill_gap(&mut sock, &mut filled) {
                    break;
                }
            }
            // Stop: whatever is already queued belongs inside the recording, so write it,
            // then the silence for chunks the mixer dropped. Without this a stop that
            // arrives while the output is behind leaves the track short by the queue.
            while let Ok(chunk) = rx.try_recv() {
                if !write_chunk(&mut sock, &chunk) {
                    break;
                }
            }
            let _ = fill_gap(&mut sock, &mut filled);
            sync_drops();
            let _ = sock.shutdown(Shutdown::Both);
        })
}

/// The stall watchdog: turns "FFmpeg has taken no video for [`STALL_BOUND`]" into a failure the
/// supervisor can act on. Only a live output needs it (a file's writer is bounded by `Stop`).
/// Split from [`Output::start_child`]; the body is unchanged.
fn spawn_stall_watchdog(
    stats: Arc<OutputStats>,
    child: Arc<Mutex<Child>>,
    life: OutputHandle,
    stop: Arc<AtomicBool>,
    started_at: Instant,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("output-watchdog".into())
        .spawn(move || {
        loop {
            thread::sleep(STALL_POLL);
            if stop.load(Ordering::Relaxed)
                || !stats.running.load(Ordering::Relaxed)
            {
                break;
            }
            if !stats.write_in_flight.load(Ordering::Relaxed) {
                continue;
            }
            let idle = (started_at.elapsed().as_micros() as u64)
                .saturating_sub(stats.last_write_us.load(Ordering::Relaxed));
            if Duration::from_micros(idle) < STALL_BOUND {
                continue;
            }
            log::warn!(
                "output stalled: FFmpeg has taken no video for {:.0} s; treating the connection as dead",
                STALL_BOUND.as_secs_f64()
            );
            stats.fail_classified(
                FailureClass::Network,
                &format!(
                    "the stream stopped accepting data for {} s (connection lost)",
                    STALL_BOUND.as_secs()
                ),
            );
            life.failed();
            // The pipe write only returns once the reader is gone.
            let _ = child.lock().kill();
            break;
        }
    })
}

/// The disk guard: stops the output before the recording volume is full so FFmpeg can still
/// write the trailer/index. Files only (a stream has no volume, a replay ring is disposable).
/// Split from [`Output::start_child`]; the body is unchanged.
fn spawn_disk_guard(
    stats: Arc<OutputStats>,
    life: OutputHandle,
    closed: Arc<AtomicBool>,
    audio: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    path: PathBuf,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("output-disk-guard".into())
        .spawn(move || {
            'monitor: loop {
                // Poll free space every LOW_SPACE_POLL, but wake every 100 ms so a Stop does
                // not wait for the next poll before the thread can be joined.
                for _ in 0..(LOW_SPACE_POLL.as_millis() / 100) {
                    thread::sleep(Duration::from_millis(100));
                    if stop.load(Ordering::Relaxed) || !stats.running.load(Ordering::Relaxed) {
                        break 'monitor;
                    }
                }
                let Some(free) = free_bytes_on(&path) else {
                    continue;
                };
                if free >= LOW_SPACE_FLOOR {
                    continue;
                }
                log::warn!(
                "output: {} free on the recording volume; stopping so the file can be finalised",
                format_bytes(free)
            );
                stats.fail_classified(
                    FailureClass::Disk,
                    &format!(
                        "not enough space on the recording volume ({} free)",
                        format_bytes(free)
                    ),
                );
                life.failed();
                closed.store(true, Ordering::Relaxed);
                audio.store(true, Ordering::Relaxed);
                break;
            }
        })
}

/// Reads FFmpeg's stderr and feeds each log line to the stats, cutting runaway lines at
/// [`MAX_LOG_LINE`]. Split from [`Output::start_child`]; the body is unchanged.
fn spawn_stderr_logger(
    stats: Arc<OutputStats>,
    stderr: ChildStderr,
) -> std::io::Result<JoinHandle<()>> {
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
        })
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

/// The segments a save will use: the newest `want` `.ts` files in `dir`, oldest first.
///
/// Sorted by modification time because the ring reuses names (`-segment_wrap`), so the file name
/// says nothing about age. The newest entry is included: it is the segment the muxer is writing
/// right now, and the save reads it (and packet-aligns it) rather than skipping the most recent
/// seconds of the clip.
fn replay_segments(dir: &Path, seconds: u32, segment_secs: u32) -> anyhow::Result<Vec<PathBuf>> {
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
    Ok(segs[segs.len().saturating_sub(want)..]
        .iter()
        .map(|(_, p)| p.clone())
        .collect())
}

/// How much of the **oldest** part of a replay selection is copied to `%TEMP%` before the save.
///
/// The ring keeps recording during a save, and a full ring overwrites its oldest segment next —
/// exactly where a chronological read starts. Copying that head removes the race. Everything after
/// it is read straight from the ring, which cannot reach it first: overwriting the segment `i`
/// places past the head needs `i * segment_secs` of recording, while the save consumes a segment in
/// about `segment_bytes / throughput` — and the same volume was just writing that segment at the
/// recording rate. Ten seconds of head is ~25 MB at 20 Mbit/s (a few ms here) instead of the whole
/// selection (measured: 229 ms / 770 MB for a full 5-minute ring).
const REPLAY_STAGE_SECS: u32 = 10;

/// How many leading segments a selection stages: at least one, never more than the selection.
fn replay_stage_head(segment_secs: u32, total: usize) -> usize {
    let head = REPLAY_STAGE_SECS.div_ceil(segment_secs.max(1)) as usize;
    head.clamp(1, total.max(1))
}

/// One input of a save: the file to read, exactly how many bytes of it, and when it was planned.
struct SaveInput {
    path: PathBuf,
    len: u64,
    /// When the file was last written at planning time. A closed segment the ring has not reached
    /// still has it; the newest one may change (it is being appended to); `None` marks the
    /// snapshot's own copy, which nothing else writes.
    modified: Option<std::time::SystemTime>,
}

/// Whether a segment still holds what the save planned to read.
///
/// The newest segment may only have grown since planning; anything else that changed length or
/// modification time was replaced under the save (the ring wrapped sooner than its recording rate
/// predicts), and reading it would splice a different part of the recording into the clip.
fn still_planned(input: &SaveInput, meta: &std::fs::Metadata, newest: bool) -> bool {
    if meta.len() < input.len {
        return false;
    }
    if newest || input.modified.is_none() {
        return true;
    }
    meta.len() == input.len && meta.modified().ok() == input.modified
}

/// A private copy of the head of a replay selection, so the save never reads a file the still-
/// recording ring can overwrite before it gets there. Removed when dropped.
struct SegmentSnapshot {
    dir: PathBuf,
}

impl SegmentSnapshot {
    fn new() -> anyhow::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!(
                "ferrous-replay-save-{}-{}-{n}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Describes every input of the save, in order: the first `head` segments copied into the
    /// snapshot, the rest read from the ring as the muxer consumes them.
    ///
    /// Each length is a whole number of 188-byte MPEG-TS packets: the newest segment is being
    /// appended to while it is read, and a half-written packet at the end would make the demuxer
    /// drop more than the tail. Closed segments are already packet-aligned, so this is a no-op for
    /// them.
    fn inputs(&self, segments: &[PathBuf], head: usize) -> anyhow::Result<Vec<SaveInput>> {
        const TS: u64 = 188;
        let mut out = Vec::with_capacity(segments.len());
        for (i, src) in segments.iter().enumerate() {
            if i < head {
                let name = format!("part{i:03}.ts");
                let dst = self.dir.join(name);
                let mut input = match std::fs::File::open(src) {
                    Ok(f) => f,
                    // A segment the ring has already replaced: it contributed nothing to the save.
                    Err(_) => continue,
                };
                let mut output = std::fs::File::create(&dst).map_err(|e| {
                    anyhow::anyhow!(
                        "couldn't stage {} for the replay save in {}: {e}",
                        src.display(),
                        self.dir.display()
                    )
                })?;
                std::io::copy(&mut input, &mut output).map_err(|e| {
                    anyhow::anyhow!("couldn't copy {} for the replay save: {e}", src.display())
                })?;
                output.sync_all()?;
                let len = output.metadata()?.len();
                let whole = len - len % TS;
                if whole != len {
                    output.set_len(whole)?;
                }
                out.push(SaveInput {
                    path: dst,
                    len: whole,
                    modified: None,
                });
            } else {
                // Read straight from the ring: capture the length now, so the feeder reads exactly
                // the bytes that existed when the save was planned (the newest segment keeps
                // growing while it is read).
                let Ok(meta) = std::fs::metadata(src) else {
                    continue;
                };
                let len = meta.len() - meta.len() % TS;
                if len == 0 {
                    continue;
                }
                out.push(SaveInput {
                    path: src.clone(),
                    len,
                    modified: meta.modified().ok(),
                });
            }
        }
        if out.is_empty() {
            anyhow::bail!("the replay buffer is empty");
        }
        Ok(out)
    }
}

impl Drop for SegmentSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Where a replay save writes: `Replay <unix seconds>.<ext>`, then ` (2)`, ` (3)` … in `folder`.
///
/// Two saves in the same second therefore get two names, and an existing clip is never replaced:
/// the name is checked against the disk *and* against every name this process has already handed
/// out (two saves can be prepared at the same instant, before either file exists). Returns the
/// vertical companion's path too, named the way the shell already presents it.
pub fn replay_clip_paths(folder: &Path, format: RecordingFormat) -> (PathBuf, PathBuf) {
    use std::sync::Mutex;
    static CLAIMED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let stem = format!("Replay {}", chrono::Local::now().timestamp());
    let ext = format.extension();
    let mut claimed = CLAIMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for n in 1.. {
        let main = folder.join(if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({n}).{ext}")
        });
        let vertical = folder.join(if n == 1 {
            format!("{stem} (vertical).{ext}")
        } else {
            format!("{stem} ({n}) (vertical).{ext}")
        });
        if main.exists() || vertical.exists() || claimed.contains(&main) {
            continue;
        }
        claimed.push(main.clone());
        claimed.push(vertical.clone());
        // Names are timestamped, so claims older than the last few seconds can never collide with a
        // new save; drop them to keep the list bounded over a long-running process.
        if claimed.len() > 128 {
            let excess = claimed.len() - 128;
            claimed.drain(..excess);
        }
        return (main, vertical);
    }
    unreachable!("the name space is unbounded")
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
    let chosen = replay_segments(dir, seconds, segment_secs)?;
    // Copy the head, stream the rest: the ring keeps recording while the save runs and its next
    // write replaces the oldest segment (see `REPLAY_STAGE_SECS`), so only that head needs to be a
    // private copy. A 5-minute save used to stage the whole ring (~770 MB); now it stages about
    // 25 MB and reads the rest from the ring in order.
    let snapshot = SegmentSnapshot::new()?;
    let head = replay_stage_head(segment_secs, chosen.len());
    let inputs = snapshot.inputs(&chosen, head)?;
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
        .spawn()
        .map_err(|e| {
            anyhow::anyhow!("couldn't start the replay muxer for {}: {e}", out.display())
        })?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feeder = std::thread::spawn(move || -> anyhow::Result<()> {
        let last = inputs.len().saturating_sub(1);
        for (i, input) in inputs.into_iter().enumerate() {
            let src = match std::fs::File::open(&input.path) {
                Ok(f) => f,
                // A segment the ring has already replaced: it contributed nothing to the save.
                Err(_) => continue,
            };
            let replaced = match src.metadata() {
                Ok(meta) => !still_planned(&input, &meta, i == last),
                Err(_) => false,
            };
            if replaced {
                anyhow::bail!(
                    "the replay ring replaced {} while the save was running",
                    input.path.display()
                );
            }
            let copied = std::io::copy(&mut src.take(input.len), &mut stdin).map_err(|e| {
                anyhow::anyhow!(
                    "couldn't feed {} to the replay muxer: {e}",
                    input.path.display()
                )
            })?;
            if copied < input.len {
                // The ring overwrote a segment sooner than its recording rate predicts. Fail the
                // save rather than hand the muxer a clip with a silent hole in the middle.
                anyhow::bail!(
                    "the replay ring replaced {} while it was being read ({copied} of {} bytes)",
                    input.path.display(),
                    input.len
                );
            }
        }
        Ok(())
    });
    let o = child.wait_with_output()?;
    let fed = feeder
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the replay feeder thread panicked")));
    // Prefer the muxer's own message when it failed; a broken pipe from the feeder is the
    // consequence of that, not the cause.
    let failure = if !o.status.success() {
        Some(String::from_utf8_lossy(&o.stderr).trim().to_string())
    } else {
        fed.err().map(|e| e.to_string())
    };
    if let Some(why) = failure {
        // The name was freshly claimed by `replay_clip_paths`, so anything at `out` is this save's
        // own corpse: remove it rather than leave a 0-byte/unplayable clip beside a working ring.
        let removed = std::fs::remove_file(out).is_ok();
        let free = free_bytes_on(out)
            .map(format_bytes)
            .unwrap_or_else(|| "unknown".into());
        anyhow::bail!(
            "saving replay failed for {}: {why} — {free} free on that volume{}",
            out.display(),
            if removed {
                "; the partial clip was removed, the replay buffer is untouched"
            } else {
                "; the replay buffer is untouched"
            }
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
                "13",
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
        // 10 s from a 13 s ring: six 2 s segments, five staged and the last one streamed from the
        // ring, so the end-to-end path exercises both halves of the selection.
        save_replay(ff, &dir, 10, 2, &out, RecordingFormat::Mkv).unwrap();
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
            assert!(t.len() > 400, "{stream}: {} packets", t.len());
            let span = t.last().copied().unwrap_or(0.0) - t.first().copied().unwrap_or(0.0);
            assert!(
                span > 9.0,
                "{stream}: the whole selection is in the clip ({span:.1} s)"
            );
            let worst = t.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
            assert!(worst < 0.03, "{stream}: a {:.0} ms hole", worst * 1000.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The save writes its own snapshot: a segment the muxer is still appending to is copied and
    /// truncated to whole 188-byte TS packets, and a segment that disappears between the listing
    /// and the copy contributes nothing. Neither can tear the clip.
    #[test]
    fn a_save_snapshots_closed_and_live_segments_without_reading_a_torn_tail() {
        let dir = std::env::temp_dir().join(format!("ferrous-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // One closed segment (a whole number of TS packets) and one "live" one with a half-written
        // packet at the end, as an append in progress leaves it.
        let packet: Vec<u8> = (0..188).map(|i| (i % 251) as u8).collect();
        let mut closed = Vec::new();
        for _ in 0..10 {
            closed.extend_from_slice(&packet);
        }
        let mut live = closed.clone();
        live.extend_from_slice(&packet[..100]);
        std::fs::write(dir.join("seg000.ts"), &closed).unwrap();
        std::fs::write(dir.join("seg001.ts"), &live).unwrap();

        let snapshot = SegmentSnapshot::new().unwrap();
        let inputs = snapshot
            .inputs(&[dir.join("seg000.ts"), dir.join("seg001.ts")], 2)
            .unwrap();
        assert_eq!(inputs.len(), 2);
        let a = std::fs::read(&inputs[0].path).unwrap();
        let b = std::fs::read(&inputs[1].path).unwrap();
        assert_eq!(a, closed, "a closed segment is copied byte for byte");
        assert_eq!(b.len(), closed.len(), "the partial packet is dropped");
        assert_eq!(
            inputs[1].len as usize,
            closed.len(),
            "the copy reads exactly the whole packets"
        );
        assert_eq!(b.len() % 188, 0, "every copy is packet aligned");

        // The snapshot is independent of the source: appending to the live segment afterwards
        // cannot change what the save reads.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join("seg001.ts"))
            .unwrap();
        use std::io::Write as _;
        f.write_all(&packet).unwrap();
        drop(f);
        assert_eq!(std::fs::read(&inputs[1].path).unwrap().len(), closed.len());

        // A segment the ring replaced is skipped, not fatal; one past the staged head is read
        // straight from the ring, with its length captured (and packet-aligned) up front.
        let inputs = snapshot
            .inputs(&[dir.join("gone.ts"), dir.join("seg000.ts")], 1)
            .unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].path, dir.join("seg000.ts"));
        assert_eq!(
            inputs[0].len as usize,
            closed.len(),
            "a streamed segment is read for exactly the packets it had"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A long save copies only the head of the selection: the ring overwrites its oldest segment
    /// next, so the head is the part the copy has to protect. The rest is read straight from the
    /// ring (measured: a 5-minute / 770 MB ring staged in 229 ms before, ~25 MB now).
    #[test]
    fn a_long_replay_save_stages_only_the_head_of_the_selection() {
        let dir = std::env::temp_dir().join(format!("ferrous-stage-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = vec![0x47u8; 188 * 5];
        bytes.extend_from_slice(&[0u8; 77]); // a torn tail, as an append in progress leaves it
        let chosen: Vec<PathBuf> = (0..12)
            .map(|i| {
                let path = dir.join(format!("seg{i:03}.ts"));
                std::fs::write(&path, &bytes).unwrap();
                path
            })
            .collect();
        let snapshot = SegmentSnapshot::new().unwrap();
        assert_eq!(
            replay_stage_head(2, 12),
            5,
            "10 s of a 2 s ring is five segments"
        );
        let inputs = snapshot.inputs(&chosen, 5).unwrap();
        assert_eq!(inputs.len(), 12);
        for (i, input) in inputs.iter().enumerate() {
            assert_eq!(input.len, 188 * 5, "packet aligned, torn tail dropped");
            if i < 5 {
                assert!(
                    input.path.starts_with(&snapshot.dir),
                    "{i} is staged: {:?}",
                    input.path
                );
            } else {
                assert_eq!(input.path, chosen[i], "{i} streams straight from the ring");
            }
        }
        // A short save stages the whole selection (the copy is small); a segment longer than the
        // head window still stages one.
        assert_eq!(replay_stage_head(2, 3), 3);
        assert_eq!(replay_stage_head(30, 4), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The guard that turns "the ring wrapped under the save" into a loud failure instead of a clip
    /// with someone else's seconds spliced in: growth is fine only for the newest segment.
    #[test]
    fn a_replaced_ring_segment_is_not_mistaken_for_the_planned_one() {
        let dir = std::env::temp_dir().join(format!("ferrous-planned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let seg = dir.join("seg000.ts");
        std::fs::write(&seg, vec![0x47u8; 188 * 5]).unwrap();
        let snapshot = SegmentSnapshot::new().unwrap();
        // head = 0: the segment is described as a streamed one, as a long save's tail is.
        let inputs = snapshot.inputs(std::slice::from_ref(&seg), 0).unwrap();
        let input = &inputs[0];
        let meta = || std::fs::metadata(&seg).unwrap();
        assert!(still_planned(input, &meta(), true));
        assert!(still_planned(input, &meta(), false));

        // The muxer appends to the newest segment while it is read: growth is expected there.
        let mut f = std::fs::OpenOptions::new().append(true).open(&seg).unwrap();
        use std::io::Write as _;
        f.write_all(&[0x47u8; 188]).unwrap();
        drop(f);
        assert!(still_planned(input, &meta(), true), "the live tail grows");
        assert!(
            !still_planned(input, &meta(), false),
            "a closed segment that grew was replaced"
        );

        // The ring wrapping truncates an old segment: neither case may read it.
        std::fs::write(&seg, vec![0x47u8; 188 * 3]).unwrap();
        assert!(!still_planned(input, &meta(), false));
        assert!(!still_planned(input, &meta(), true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two saves in one second are two clips: the name is claimed in memory (before either file
    /// exists) as well as checked on disk, so the second can never overwrite the first.
    #[test]
    fn two_saves_in_the_same_second_get_two_names_and_never_replace_a_clip() {
        let dir = std::env::temp_dir().join(format!("ferrous-clip-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (first, first_vertical) = replay_clip_paths(&dir, RecordingFormat::Mp4);
        let (second, second_vertical) = replay_clip_paths(&dir, RecordingFormat::Mp4);
        assert_ne!(first, second);
        assert_ne!(first_vertical, second_vertical);
        assert_ne!(first, first_vertical);
        assert!(
            !first.exists() && !second.exists(),
            "claiming a name must not leave a 0-byte clip behind"
        );
        assert_eq!(first.extension().unwrap(), "mp4");

        // A clip already on disk with that name is never chosen again.
        std::fs::write(&first, b"previous clip").unwrap();
        let (third, _) = replay_clip_paths(&dir, RecordingFormat::Mp4);
        assert_ne!(third, first);
        assert_ne!(std::fs::read(&first).unwrap(), b"");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dead connection must become a state change, not an invisible hang. The fake muxer here
    /// never reads its input, exactly like a dead RTMP socket on the other side of FFmpeg: the
    /// writer's `write_all` blocks forever, the queue fills (bounded: 8 frames, everything after is
    /// dropped and counted), and the watchdog must fail the output as `Network` inside
    /// `STALL_BOUND`, which is what makes the engine say "reconnecting" and try again.
    #[test]
    fn a_dead_muxer_surfaces_as_a_network_failure_instead_of_hanging() {
        let (program, args) = blocking_muxer();
        if std::process::Command::new(&program)
            .arg("-version")
            .output()
            .is_err()
            && !cfg!(windows)
        {
            eprintln!("no blocking muxer; skipping");
            return;
        }
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.ffmpeg = program;
        c.target = Target::Stream {
            url: "rtmp://host/app/key".into(),
        };
        c.video = VideoSettings {
            base_width: 320,
            base_height: 180,
            output_width: 320,
            output_height: 180,
            fps: 30,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        };
        let out = Output::start_child(c, vec![], None, None, args, vec![]).unwrap();
        let frame = VideoFrame::solid(320, 180, [1, 2, 3, 255]);
        let started = Instant::now();
        // Push at a realistic cadence; the render loop must never block (try_send), so this loop
        // keeps running while the writer is stuck.
        while started.elapsed() < STALL_BOUND + Duration::from_secs(4) {
            out.push_frame(&frame);
            if !out.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let took = started.elapsed();
        assert!(
            !out.is_running(),
            "a muxer that never reads was still reported live after {took:?}"
        );
        assert_eq!(
            out.failure_class(),
            Some(FailureClass::Network),
            "a stalled live output is a network failure, not a disk or unknown one"
        );
        assert!(
            took < STALL_BOUND + Duration::from_secs(3),
            "the stall surfaced after {took:?}, bound is {STALL_BOUND:?}"
        );
        assert!(
            out.stats.frames_skipped.load(Ordering::Relaxed) > 0,
            "the queue is bounded: later frames are dropped, not buffered"
        );
        assert!(
            out.stats.frames_skipped.load(Ordering::Relaxed) <= 400,
            "the buffer did not grow without bound"
        );
        let report = out.stop_report();
        assert!(!report.is_ok());
        assert!(
            report
                .error
                .unwrap_or_default()
                .contains("stopped accepting"),
            "the report names the stall"
        );
    }

    /// A real executable that ignores its stdin and stays alive: the muxer of a dead connection.
    fn blocking_muxer() -> (PathBuf, Vec<String>) {
        #[cfg(windows)]
        {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            let ping = PathBuf::from(root).join("System32").join("ping.exe");
            (ping, vec!["-n".into(), "60".into(), "127.0.0.1".into()])
        }
        #[cfg(not(windows))]
        {
            (PathBuf::from("/bin/sleep"), vec!["60".into()])
        }
    }

    /// A save that starts while the ring is **wrapping** (the segment muxer reuses `seg000.ts` …)
    /// must still produce an intact clip: the save copies its own snapshot first, packet-aligning
    /// the live segment, so names being rewritten underneath it cannot tear the file. Two saves in
    /// the same session get two distinct clips.
    #[test]
    fn a_save_during_a_ring_wrap_produces_intact_clips() {
        let ff = Path::new("ffmpeg");
        if ffmpeg::command(ff).arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ferrous-wrap-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A ring of 3 x 1 s: it wraps every 3 s, so a save 3.5 s in is copying names the muxer is
        // about to reuse. `-re` keeps it real time; the process is killed at the end.
        let mut muxer = ffmpeg::command(ff)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                "20",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "30",
                "-force_key_frames",
                "expr:gte(t,n_forced*1)",
                "-c:a",
                "aac",
                "-f",
                "segment",
                "-segment_time",
                "1",
                "-segment_wrap",
                "3",
                "-segment_format",
                "mpegts",
            ])
            .arg(dir.join("seg%03d.ts"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Let it fill past the wrap point.
        std::thread::sleep(Duration::from_millis(4000));
        let (first, _) = replay_clip_paths(&dir, RecordingFormat::Mkv);
        let (second, _) = replay_clip_paths(&dir, RecordingFormat::Mkv);
        assert_ne!(first, second);
        save_replay(ff, &dir, 3, 1, &first, RecordingFormat::Mkv).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        save_replay(ff, &dir, 3, 1, &second, RecordingFormat::Mkv).unwrap();
        let _ = muxer.kill();
        let _ = muxer.wait();
        for clip in [&first, &second] {
            let duration = probe_text(
                &["-show_entries", "format=duration", "-of", "csv=p=0"],
                clip,
            );
            let duration: f64 = duration.trim().trim_end_matches(',').parse().unwrap_or(0.0);
            assert!(
                duration > 1.5,
                "{} is {duration:.2} s: the wrap tore the clip",
                clip.display()
            );
            assert!(
                last_pts(clip, "v") > 1.0,
                "{} has no decodable video",
                clip.display()
            );
        }
        assert!(first.exists() && second.exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
    }

    /// A recording must survive its own finalise being interrupted: the stop grace can be exceeded
    /// (a stalled disk, a long relocation, a stopped process). Fragmented MP4 writes the moov up
    /// front and a self-contained fragment per keyframe, so a killed file still opens and keeps the
    /// duration it recorded; `+faststart` (the old layout) writes no index until close and a killed
    /// file is unusable (`moov atom not found`, measured on this box).
    #[test]
    fn a_killed_fragmented_mp4_recording_is_still_playable() {
        let ff = Path::new("ffmpeg");
        if ffmpeg::command(ff).arg("-version").output().is_err() {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        probe_queue_once();
        let dir = std::env::temp_dir().join(format!("ferrous-killed-mp4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("killed.mp4");
        let (w, h, fps) = (320u32, 180u32, 30u32);
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.ffmpeg = ff.to_path_buf();
        c.target = Target::File {
            path: path.clone(),
            format: RecordingFormat::Mp4,
        };
        c.video = VideoSettings {
            base_width: w,
            base_height: h,
            output_width: w,
            output_height: h,
            fps,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        };
        c.encoder.keyframe_interval_secs = 1; // a self-contained fragment every second
        c.encoder.preset = "ultrafast".into();
        let args = build_args(&c, &[]);
        assert!(
            args.join(" ")
                .contains("+frag_keyframe+empty_moov+default_base_moof"),
            "an MP4 recording must be fragmented: {}",
            args.join(" ")
        );
        assert!(!args.join(" ").contains("faststart"), "{}", args.join(" "));
        let mut child = ffmpeg::command(ff)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let frame = VideoFrame::solid(w, h, [10, 20, 30, 255]);
        use std::io::Write as _;
        for _ in 0..(fps * 3) {
            if stdin.write_all(&frame.data).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1000 / u64::from(fps)));
        }
        // What the grace expiring does: the muxer never gets to write its trailer.
        let _ = child.kill();
        let _ = child.wait();
        drop(stdin);

        let duration = probe_text(
            &["-show_entries", "format=duration", "-of", "csv=p=0"],
            &path,
        );
        let duration: f64 = duration.trim().trim_end_matches(',').parse().unwrap_or(0.0);
        assert!(
            duration >= 2.0,
            "a killed fragmented MP4 must keep its recorded duration, got {duration:.2} s"
        );
        assert!(
            last_pts(&path, "v") >= 1.5,
            "the killed file must still decode video"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A full volume's stop message says *which* volume and how much room is left; a session-limit
    /// stop carries the hint; every other class is passed through untouched.
    #[test]
    fn a_stop_message_names_the_path_and_free_space_or_the_hint() {
        let dir = std::env::temp_dir().join(format!("ferrous-describe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rec.mkv");
        let target = Target::File {
            path: file.clone(),
            format: RecordingFormat::Mkv,
        };
        let disk = describe_failure(
            "FFmpeg stopped accepting video: No space left on device",
            Some(FailureClass::Disk),
            &target,
        );
        assert!(
            disk.contains(&file.display().to_string()),
            "the volume/path is named: {disk}"
        );
        assert!(disk.contains("free"), "the free space is named: {disk}");
        let limit = describe_failure(
            "OpenEncodeSessionEx failed: out of memory (10)",
            Some(FailureClass::SessionLimit),
            &target,
        );
        assert!(
            limit.contains(ferrous_nvenc::SESSION_LIMIT_HINT),
            "the actionable hint is there: {limit}"
        );
        for class in [
            Some(FailureClass::Device),
            Some(FailureClass::Network),
            Some(FailureClass::Encoder),
            Some(FailureClass::Unknown),
            None,
        ] {
            assert_eq!(
                describe_failure("the cause", class, &target),
                "the cause",
                "{class:?} must be passed through"
            );
        }
        // A stream has no volume to name.
        let stream = Target::Stream {
            url: "rtmp://host/app/key".into(),
        };
        assert_eq!(
            describe_failure("the cause", Some(FailureClass::Disk), &stream),
            "the cause"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save that cannot write its clip fails loudly, names the path, leaves no clip, and does not
    /// touch the ring. (`out` in a missing folder makes the muxer fail at open; the full-volume twin
    /// is `tests/full_volume.rs`.)
    #[test]
    fn a_failed_replay_save_names_the_path_and_leaves_the_ring_alone() {
        let ff = Path::new("ffmpeg");
        if ffmpeg::command(ff).arg("-version").output().is_err() {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ferrous-save-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ring = dir.join("ring");
        std::fs::create_dir_all(&ring).unwrap();
        let ok = ffmpeg::command(ff)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-t",
                "2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "30",
                "-f",
                "segment",
                "-segment_time",
                "2",
                "-segment_format",
                "mpegts",
            ])
            .arg(ring.join("seg%03d.ts"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let ring_before = ring_contents(&ring);
        assert!(!ring_before.is_empty(), "the ring has a segment to save");
        let missing = dir.join("no-such-folder").join("clip.mkv");
        let error = save_replay(ff, &ring, 2, 2, &missing, RecordingFormat::Mkv)
            .expect_err("a save into a missing folder must fail");
        let text = format!("{error:#}");
        assert!(
            text.contains(&missing.display().to_string()),
            "the error names the destination: {text}"
        );
        assert!(!missing.exists(), "no clip was left behind");
        assert_eq!(
            ring_contents(&ring),
            ring_before,
            "the replay ring must be untouched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ring_contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "ts"))
            .map(|p| {
                let bytes = std::fs::read(&p).unwrap_or_default();
                (p, bytes)
            })
            .collect();
        out.sort();
        out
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

    /// The timeline comes from *when* the video arrived, never from how many frames did: the raw
    /// video input is wall-clock timestamped (`-use_wallclock_as_timestamps 1`) and the frame-sync
    /// mode follows the target (vfr for files so a hole stays a hole, cfr for live so a hole is
    /// held at the frame rate — see `docs/archive/wip/perf/AUDIT-STREAM-RECORD-REPLAY.md` R-1). Audio is
    /// *not* wall-clock timestamped: a raw demuxer has no start time, so FFmpeg leaves it on an
    /// absolute clock that does not line up with the video's shifted one; the writer instead keeps
    /// the audio timeline by writing silence for the chunks the mixer had to drop, and
    /// `aresample=async=1` keeps a discontinuity from collapsing the track.
    #[test]
    fn timestamps_are_wall_clock_and_fps_mode_follows_the_target() {
        let j = build_args(&cfg("libx264", ConversionMode::Ferrous), &[5000]).join(" ");
        assert_eq!(
            j.matches("-use_wallclock_as_timestamps 1").count(),
            1,
            "the video input, and only the video input: {j}"
        );
        assert!(
            j.find("-use_wallclock_as_timestamps").unwrap() < j.find("-i pipe:0").unwrap(),
            "it is an input option: {j}"
        );
        assert!(j.contains("-fps_mode vfr"), "a file keeps the gap: {j}");
        assert!(
            j.contains("-af aresample=async=1:min_hard_comp=0.100"),
            "a dropped chunk is silence, not a shorter track: {j}"
        );
        assert!(
            !j.contains("-fps_mode cfr"),
            "a file must not duplicate into a CFR timeline: {j}"
        );

        // Live: the same timestamping, but CFR, because a service wants a constant frame rate
        // and a viewer should see a held picture rather than a timestamp jump.
        let mut live = cfg("libx264", ConversionMode::Ferrous);
        live.target = Target::Stream {
            url: "rtmp://host/app/key".into(),
        };
        let j = build_args(&live, &[5000]).join(" ");
        assert!(j.contains("-fps_mode cfr"), "{j}");
        assert!(
            j.contains("-rw_timeout 3000000"),
            "a dead socket must fail inside FFmpeg, not hang the writer: {j}"
        );
        assert_eq!(
            j.matches("-use_wallclock_as_timestamps 1").count(),
            1,
            "{j}"
        );
        // A file has no socket to time out.
        let j = build_args(&cfg("libx264", ConversionMode::Ferrous), &[5000]).join(" ");
        assert!(!j.contains("-rw_timeout"), "{j}");

        // The replay ring holds wall-clock seconds, so it uses CFR too.
        let mut replay = cfg("libx264", ConversionMode::Ferrous);
        replay.target = Target::Replay {
            dir: "ring".into(),
            segment_secs: 2,
            count: 33,
        };
        let j = build_args(&replay, &[5000]).join(" ");
        assert!(j.contains("-fps_mode cfr"), "{j}");

        // The vertical companion is a file at its own size: same flags, its own frame size.
        let mut vertical = cfg("libx264", ConversionMode::Ferrous);
        vertical.video.base_width = 1080;
        vertical.video.base_height = 1920;
        vertical.video.output_width = 1080;
        vertical.video.output_height = 1920;
        let j = build_args(&vertical, &[5000]).join(" ");
        assert!(j.contains("-fps_mode vfr"), "{j}");
        assert!(j.contains("-video_size 1080x1920"), "{j}");
        assert_eq!(
            j.matches("-use_wallclock_as_timestamps 1").count(),
            1,
            "{j}"
        );

        // The compressed (zero-copy) path carries its own timestamps: no wall-clock override, and
        // no frame-rate filter, because FFmpeg only copies those packets.
        let j = build_args_for(
            &cfg("h264_nvenc", ConversionMode::Ferrous),
            &[5000],
            Some("h264"),
        )
        .join(" ");
        assert!(!j.contains("-use_wallclock_as_timestamps"), "{j}");
        assert!(!j.contains("-fps_mode"), "{j}");
    }

    /// A replay ring is cut at `segment_secs`, so its GOP must fit inside a segment; a normal
    /// recording keeps the configured interval. The in-process encoder caps its replay GOP at the
    /// segment too; both go through `replay_keyframe_secs`, so the two paths cannot drift.
    #[test]
    fn a_replay_gop_is_capped_at_the_segment_and_a_recording_is_not() {
        // The settings the encode lane flagged: 60 fps, the UI's 10 s interval, a 5 s segment.
        // `-g 600` would run past two segments, so a piece could start mid-GOP.
        let mut replay = cfg("libx264", ConversionMode::Ferrous);
        replay.video.fps = 60;
        replay.encoder.keyframe_interval_secs = 10;
        replay.target = Target::Replay {
            dir: "ring".into(),
            segment_secs: 5,
            count: 13,
        };
        let j = build_args(&replay, &[5000]).join(" ");
        assert!(
            j.contains("-g 300 -keyint_min 300"),
            "the GOP is capped at the 5 s segment: {j}"
        );
        assert!(!j.contains("-g 600"), "{j}");
        // A configured interval shorter than the segment is kept, never lengthened.
        replay.encoder.keyframe_interval_secs = 2;
        let j = build_args(&replay, &[5000]).join(" ");
        assert!(j.contains("-g 120 -keyint_min 120"), "{j}");
        // A recording has no segment to fit: it uses the interval as asked.
        replay.target = Target::File {
            path: "out.mkv".into(),
            format: RecordingFormat::Mkv,
        };
        replay.encoder.keyframe_interval_secs = 10;
        let j = build_args(&replay, &[5000]).join(" ");
        assert!(j.contains("-g 600"), "the recording keeps the GOP: {j}");
        // The cap itself, as the one rule both paths call.
        assert_eq!(replay_keyframe_secs(10, 5), 5);
        assert_eq!(replay_keyframe_secs(2, 5), 2);
        assert_eq!(replay_keyframe_secs(5, 5), 5);
        assert_eq!(replay_keyframe_secs(10, 0), 1);
        assert_eq!(replay_keyframe_secs(0, 5), 1);
    }

    /// The probe cache is process-wide, so these tests must not interleave with each other's
    /// fingerprint assertions (the map keeps distinct binaries apart, but the probe-run counters and
    /// the global answer are still shared).
    static QUEUE_CACHE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The `-thread_queue_size` probe is one process for the life of the process: `prewarm_ffmpeg`
    /// runs it, and a crowd of callers racing it afterwards spawns nothing. That is what keeps the
    /// first output start the same shape as the second (see `tests/prewarm.rs` for the timings).
    #[test]
    fn prewarm_runs_the_input_queue_probe_once() {
        let _serial = QUEUE_CACHE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        prewarm_ffmpeg(Path::new("ffmpeg"));
        // Assert on the per-binary cache (keyed by fingerprint, so race-free): a concurrent test's
        // probe targets a different binary and cannot affect this read.
        assert_ne!(
            cached_input_queue_option(Path::new("ffmpeg")),
            None,
            "a prewarmed process has an answer, so the start path no longer guesses"
        );
        let runs = probe_runs(Path::new("ffmpeg"));
        assert!(runs >= 1, "the first prewarm probes");
        let barrier = Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    for _ in 0..25 {
                        prewarm_ffmpeg(Path::new("ffmpeg"));
                    }
                });
            }
        });
        assert_eq!(
            probe_runs(Path::new("ffmpeg")),
            runs,
            "200 cached prewarms must not spawn another probe"
        );
    }

    fn fake_queue_binary(tag: &str, bytes: &[u8]) -> PathBuf {
        use std::sync::atomic::AtomicU32;
        static N: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "ferrous-queue-{tag}-{}-{}.bin",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).expect("write the fake binary");
        path
    }

    /// E13: the first start after launch runs the probe once; a second start reads the same cached
    /// answer and spawns nothing. The counter is the number of probe invocations (a mocked binary
    /// that cannot be launched still counts as the one attempt; the point is that a repeat does not
    /// reach the spawn at all).
    #[test]
    fn the_cached_queue_probe_agrees_on_a_second_start_and_spawns_once() {
        let _serial = QUEUE_CACHE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = fake_queue_binary("same", b"not a real ffmpeg");
        let before = probe_runs(&file);
        probe_input_queue_option(&file);
        assert_eq!(probe_runs(&file), before + 1, "the cold probe runs once");
        // Read the per-binary cache (keyed by this binary's fingerprint, so race-free): a concurrent
        // test's probe targets a different binary and cannot affect this read.
        let answer = cached_input_queue_option(&file).expect("the probe cached an answer");
        assert_ne!(answer, 0, "the process now has an answer");

        use_cached_input_queue_option(&file);
        assert_eq!(
            probe_runs(&file),
            before + 1,
            "a start on a cached binary spawns no probe"
        );
        assert_eq!(
            cached_input_queue_option(&file),
            Some(answer),
            "the second start gets the same answer"
        );

        probe_input_queue_option(&file);
        assert_eq!(
            probe_runs(&file),
            before + 1,
            "a repeat blocking probe also hits the cache"
        );
        let _ = std::fs::remove_file(&file);
    }

    /// E13: the cache is keyed by the binary fingerprint (canonical path + length + mtime), so an
    /// FFmpeg replaced in place is probed again rather than inheriting the old answer.
    #[test]
    fn a_replaced_queue_probe_binary_is_probed_again() {
        let _serial = QUEUE_CACHE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = fake_queue_binary("replace", b"first binary");
        probe_input_queue_option(&file);
        let runs = probe_runs(&file);
        assert!(cached_input_queue_option(&file).is_some());

        // A different length and mtime: the same path is not the same probe target.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"a different, longer fake binary").unwrap();
        assert_eq!(
            cached_input_queue_option(&file),
            None,
            "a changed fingerprint is a cache miss"
        );
        probe_input_queue_option(&file);
        assert_eq!(
            probe_runs(&file),
            runs + 1,
            "the replaced binary is probed again"
        );
        let _ = std::fs::remove_file(&file);
    }

    /// E13: the start path's read is a stat and one cache entry — it never spawns a process and never
    /// waits on one.
    #[test]
    fn the_start_path_reads_the_queue_probe_without_spawning() {
        let _serial = QUEUE_CACHE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = fake_queue_binary("read", b"cached");
        probe_input_queue_option(&file);
        let runs = probe_runs(&file);
        let answer = cached_input_queue_option(&file).expect("cached");
        let started = Instant::now();
        for _ in 0..100 {
            use_cached_input_queue_option(&file);
        }
        let took = started.elapsed();
        assert_eq!(probe_runs(&file), runs, "a cached read starts no probe");
        // The start path's read is the per-binary cache; assert on that (keyed by fingerprint, race-free).
        assert_eq!(cached_input_queue_option(&file), Some(answer));
        assert!(
            took < Duration::from_millis(50),
            "100 cached reads took {took:?}; the start path must not wait"
        );
        eprintln!(
            "queue probe cached read: {:.0} us each",
            took.as_secs_f64() * 1e6 / 100.0
        );
        let _ = std::fs::remove_file(&file);
    }

    /// E13 measurement: what one probe process costs (the first start used to pay it inline) and
    /// what a cached start-path read costs instead. Run with `--nocapture` to see the numbers.
    #[test]
    fn queue_probe_cost() {
        let _serial = QUEUE_CACHE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = Path::new("ffmpeg");
        if ffmpeg::command(ffmpeg).arg("-version").output().is_err() {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        let started = Instant::now();
        let _ = queue_probe_command(ffmpeg).status();
        let process = started.elapsed();
        prewarm_ffmpeg(ffmpeg); // fills the cache for the read below
        let started = Instant::now();
        let _ = cached_input_queue_option(ffmpeg);
        let cached = started.elapsed();
        eprintln!(
            "queue probe: one process {:.1} ms; cached start-path read {:.0} us",
            process.as_secs_f64() * 1000.0,
            cached.as_secs_f64() * 1e6
        );
    }

    /// The app prewarms the `-thread_queue_size` probe at engine start; a test process does not.
    /// nextest runs each test in its own process, so on a build that refuses the option in front of
    /// an input (the pinned CI FFmpeg does: `Error opening input files: Invalid argument`) the first
    /// start in every test would fail before the thing under test ran. Warm the cache in any test that
    /// starts a real output or builds its argv.
    ///
    /// The cache is keyed by binary fingerprint, so a test that probes a fake binary no longer
    /// evicts the real answer — but a test process still starts cold, so this re-warms whenever the
    /// real entry is missing, not only on the first call in the process: a `Once` would leave a later
    /// real-output test with no answer and starting FFmpeg with `-thread_queue_size` in front of an
    /// input. When the entry is present this is one `metadata` stat and a lock — no probe process.
    fn probe_queue_once() {
        let ffmpeg = Path::new("ffmpeg");
        if cached_input_queue_option(ffmpeg).is_none() {
            prewarm_ffmpeg(ffmpeg);
        }
    }

    /// A picture that arrives late keeps its time, and a picture that was never made leaves its
    /// hole. The writer used to add every wait to all later pictures: the encoder's last ones, held
    /// back by its look-ahead when a recording stops, came out 50 ms late and out of step.
    #[test]
    fn late_compressed_pictures_keep_their_times_and_missing_ones_leave_a_hole() {
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .args(["testsrc2=s=320x180:r=30:d=3", "-c:v", "libx264", "-bf", "0"])
            .args(["-x264-params", "aud=1", "-f", "h264", "-"])
            .output();
        let Some(es) = made.ok().filter(|o| o.status.success()).map(|o| o.stdout) else {
            eprintln!("no ffmpeg/libx264; skipping");
            return;
        };
        let mut starts: Vec<usize> = (1..es.len() - 4)
            .filter(|&i| es[i..i + 3] == [0, 0, 1] && es[i + 3] & 0x1F == 9)
            .map(|i| i - 1)
            .collect();
        starts.push(es.len());
        probe_queue_once();
        let dir = std::env::temp_dir().join(format!("ferrous-late-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("late.mkv");
        let mut c = cfg("h264_nvenc", ConversionMode::Ferrous);
        c.video.fps = 30;
        (c.video.output_width, c.video.output_height) = (320, 180);
        c.target = Target::File {
            path: path.clone(),
            format: RecordingFormat::Mkv,
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let (out, sink) = Output::start_encoded_with_keyframe(
            c,
            vec![AudioFeed::new(rx, Arc::default())],
            "h264",
            None,
        )
        .unwrap();
        // Numbers 50 to 64 were never rendered.
        let numbers: Vec<u64> = (0..50).chain(65..90).collect();
        for (i, (&pts, at)) in numbers.iter().zip(starts.windows(2)).enumerate() {
            // 30 to 39 come 300 ms late, all at once.
            std::thread::sleep(Duration::from_millis(match i {
                30 => 300,
                31..40 => 0,
                _ => 10,
            }));
            let _ = tx.send(Arc::new(vec![0.0f32; 480 * 2]));
            assert!(sink.send(EncodedFrame {
                data: es[at[0]..at[1]].into(),
                pts,
                dts: pts as i64,
                keyframe: i == 0,
                taken: Instant::now(),
            }));
        }
        let report = out.stop_report();
        assert!(report.is_ok(), "{:?}", report.error);
        let times = probe_text(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ],
            &path,
        );
        let times: Vec<f64> = times
            .lines()
            .filter_map(|l| l.trim().trim_end_matches(',').parse().ok())
            .collect();
        let written: Vec<u64> = times
            .iter()
            .map(|t| ((t - times[0]) * 30.0).round() as u64)
            .collect();
        assert_eq!(written, numbers);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sound_is_placed_against_the_moment_of_the_first_picture() {
        assert_eq!(sound_offset(0.3, 300_000), 0);
        assert_eq!(sound_offset(0.3, 250_000), 2_400, "silence first");
        assert_eq!(sound_offset(0.3, 400_000), -4_800, "cut");
        assert_eq!(
            sound_offset(0.3, -200_000),
            24_000,
            "taken before the start"
        );
        assert_eq!(sound_offset(0.0, i64::MAX), -480_000, "bounded");
    }

    #[test]
    fn sound_after_the_stop_is_left_out() {
        let chunk = |v: f32| -> AudioChunk { Arc::new(vec![v; 960]) };
        let mut chunks = vec![chunk(1.0), chunk(2.0), chunk(3.0)];
        keep_first(&mut chunks, 5_000);
        assert_eq!(chunks.len(), 3, "less than that is all kept");
        keep_first(&mut chunks, 700);
        assert_eq!(
            chunks.iter().map(|c| c.len()).collect::<Vec<_>>(),
            [960, 440]
        );
        keep_first(&mut chunks, 0);
        assert!(chunks.is_empty());
    }

    /// A clapperboard: a white picture and a beep at the same instant, two seconds in. The pictures
    /// come out of the encoder 270 ms after they were taken, and once 300 ms later still, as on a
    /// busy graphics card. Returns (beep - flash, end of sound - end of picture, reported drift), ms.
    fn clapperboard(first_picture: i64) -> Option<(f64, f64, f64)> {
        const FPS: u64 = 30;
        const FRAMES: u64 = 90;
        const FLASH: u64 = 60;
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(format!(
                "color=black:s=320x180:r={FPS}:d=3,drawbox=c=white:t=fill:enable='eq(n,{FLASH})'"
            ))
            .args([
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-x264-params",
                "aud=1",
                "-f",
                "h264",
                "-",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let es = made.stdout;
        let mut units: Vec<usize> = (1..es.len() - 4)
            .filter(|&i| es[i..i + 3] == [0, 0, 1] && es[i + 3] & 0x1F == 9)
            .map(|i| i - 1)
            .collect();
        units.push(es.len());
        assert_eq!(units.len() as u64, FRAMES + 1);
        probe_queue_once();
        let dir = test_dir(&format!("clap{first_picture}"));
        let path = dir.join("clap.mkv");
        let mut c = cfg("h264_nvenc", ConversionMode::Ferrous);
        c.video.fps = FPS as u32;
        (c.video.output_width, c.video.output_height) = (320, 180);
        c.target = Target::File {
            path: path.clone(),
            format: RecordingFormat::Mkv,
        };
        let (tx, rx) = crossbeam_channel::bounded(200);
        let feed = AudioFeed::new(rx, Arc::default());
        let begun = Instant::now();
        let (out, sink) = Output::start_encoded_with_keyframe(c, vec![feed], "h264", None).unwrap();
        let ms = |v: i64| v as f64 / 1_000.0;
        // Seconds since `begun`, for everything below.
        let taken = |frame: u64| ms(first_picture) + frame as f64 / FPS as f64;
        let at = |t: f64| {
            if t < 0.0 {
                begun - Duration::from_secs_f64(-t)
            } else {
                begun + Duration::from_secs_f64(t)
            }
        };
        let (mut frame, mut chunk, mut ended) = (0u64, 0u64, false);
        while frame < FRAMES {
            let now = begun.elapsed().as_secs_f64();
            // A chunk is ready when its 10 ms are over. The mixer does not stop at Stop.
            while (chunk + 1) as f64 * 0.01 <= now {
                let mut samples = vec![0f32; 960];
                for (i, pair) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let t = chunk as f64 * 0.01 + i as f64 / 48_000.0;
                    if (taken(FLASH)..taken(FLASH + 1)).contains(&t) {
                        pair.fill(if i % 48 < 24 { 0.8 } else { -0.8 });
                    }
                }
                let _ = tx.try_send(Arc::new(samples));
                chunk += 1;
            }
            // Stop: as the last picture ends, while the encoder still holds the newest ones.
            if !ended && now >= taken(FRAMES) {
                out.end_sound();
                ended = true;
            }
            let held_up = if (20..30).contains(&frame) { 0.3 } else { 0.0 };
            while frame < FRAMES && taken(frame) + 0.27 + held_up <= now {
                let (a, b) = (units[frame as usize], units[frame as usize + 1]);
                assert!(sink.send(EncodedFrame {
                    data: es[a..b].into(),
                    pts: frame,
                    dts: frame as i64,
                    keyframe: frame == 0,
                    taken: at(taken(frame)),
                }));
                frame += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let report = out.stop_report();
        assert!(report.is_ok(), "{:?}", report.error);
        let decode = |args: &[&str]| {
            let out = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-copyts", "-i"])
                .arg(&path)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
            out.stdout
        };
        let luma = decode(&[
            "-map",
            "0:v",
            "-vf",
            "scale=1:1,format=gray",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ]);
        let flash = luma.iter().position(|l| *l > 128).expect("the flash");
        // Placed by its timestamps: an AAC track starts with 21 ms that players skip, and without
        // `-copyts` FFmpeg moves the whole file by them.
        let placed = "aresample=async=1:first_pts=0";
        let sound = decode(&["-map", "0:a", "-af", placed, "-ac", "1", "-f", "f32le", "-"]);
        let beep = sound
            .as_chunks::<4>()
            .0
            .iter()
            .position(|b| f32::from_le_bytes(*b).abs() > 0.3)
            .expect("the beep");
        let times = probe_text(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ],
            &path,
        );
        let times: Vec<f64> = times
            .lines()
            .filter_map(|l| l.trim().trim_end_matches(',').parse().ok())
            .collect();
        let picture_end = times[times.len() - 1] + 1.0 / FPS as f64;
        let sound_end = (sound.len() / 4) as f64 / 48_000.0;
        let _ = std::fs::remove_dir_all(&dir);
        Some((
            (beep as f64 / 48_000.0 - times[flash]) * 1_000.0,
            (sound_end - picture_end) * 1_000.0,
            f64::from(report.drift_ms.expect("drift")),
        ))
    }

    /// The whole promise, measured in a finished file: what happened together is together, and both
    /// end together, whether the first picture was taken before or after the sound began.
    #[test]
    fn picture_and_sound_of_one_moment_stay_together_to_the_end() {
        for first_picture in [-200, 150] {
            let Some((sync, end, drift)) = clapperboard(first_picture) else {
                eprintln!("no ffmpeg/libx264; skipping");
                return;
            };
            println!("first picture at {first_picture} ms: beep {sync:+.1} ms from the flash, sound ends {end:+.1} ms from the picture, reported drift {drift:+.1} ms");
            assert!(sync.abs() <= 12.0, "{sync:.1} ms apart");
            assert!(end.abs() <= 40.0, "ends {end:.1} ms apart");
            assert!(drift.abs() <= 25.0, "drift {drift:.1} ms");
        }
    }

    /// The 20 s -> 9.7 s class of failure (E1/E4 in the audit), end to end through real FFmpeg:
    /// one second of video is dropped mid-recording. Before the fix the file was short by that
    /// second (the frames after the stall were renumbered); now the picture holds and the file
    /// keeps time, with the audio drops still reported.
    #[test]
    fn a_dropped_second_is_a_gap_not_a_shorter_recording() {
        let ffmpeg = std::path::PathBuf::from("ffmpeg");
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("no ffmpeg; skipping");
            return;
        }
        probe_queue_once();
        let dir =
            std::env::temp_dir().join(format!("ferrous-gap-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gap.mkv");
        let (w, h, fps) = (320u32, 180u32, 30u32);
        let seconds = 4u32;
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.ffmpeg = ffmpeg.clone();
        c.video = VideoSettings {
            base_width: w,
            base_height: h,
            output_width: w,
            output_height: h,
            fps,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        };
        c.encoder.rate_control = ferrous_core::RateControl::Quality;
        c.encoder.quality = 30;
        c.target = Target::File {
            path: path.clone(),
            format: RecordingFormat::Mkv,
        };
        // 48 kHz stereo, one 10 ms chunk per tick, in real time.
        let (tx, rx) = crossbeam_channel::unbounded();
        let dropped = Arc::new(AtomicU64::new(0));
        let out = Output::start(c, vec![AudioFeed::new(rx, dropped.clone())]).unwrap();
        let audio = {
            let tx = tx.clone();
            let dropped = dropped.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                for i in 0..(seconds * 100) {
                    let due = start + Duration::from_millis(10 * u64::from(i));
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                    // The mixer would have counted a loss here; the output must copy it through.
                    if i == 100 {
                        dropped.store(3, Ordering::Relaxed);
                    }
                    let _ = tx.send(Arc::new(vec![0.0f32; 480 * 2]));
                }
            })
        };
        drop(tx);
        let start = Instant::now();
        let frame = VideoFrame::solid(w, h, [30, 90, 200, 255]);
        for i in 0..(fps * seconds) {
            let due = start + Duration::from_secs_f64(f64::from(i) / f64::from(fps));
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
            // One second of no frames (a stalled compositor or encoder).
            if (fps..2 * fps).contains(&i) {
                continue;
            }
            out.push_frame(&frame);
        }
        audio.join().unwrap();
        let report = out.stop_report();
        assert!(report.is_ok(), "{:?}", report.error);
        eprintln!(
            "DEBUG drift={:?} frames={} bytes={} last_error={:?}",
            report.drift_ms,
            report.frames_written,
            report.bytes_written,
            out.stats.last_error()
        );
        assert_eq!(
            report.audio_chunks_dropped, 3,
            "the mixer's loss count must reach the stop report"
        );
        assert_eq!(
            report.packets_dropped, 0,
            "an FFmpeg-encoded output has no consumer to drop packets, so the two counters stay apart"
        );

        let duration = probe_text(
            &["-show_entries", "format=duration", "-of", "csv=p=0"],
            &path,
        );
        let duration: f64 = duration.trim().trim_end_matches(',').parse().unwrap();
        let video = last_pts(&path, "v");
        assert!(
            duration >= f64::from(seconds) * 0.9,
            "the recording is {duration:.2} s for {seconds} s of wall clock: the dropped second \
             shortened the file"
        );
        assert!(
            video >= f64::from(seconds) - 0.2,
            "the video timeline ends at {video:.2} s: the gap was renumbered away"
        );
        if let Some(drift) = report.drift_ms {
            assert!(
                drift.abs() <= 150.0,
                "video and audio disagree by {drift:.0} ms (file: video {video:.2} s, duration {duration:.2} s)"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Last displayed video packet PTS, or 0 when the file has none.
    fn last_pts(path: &Path, stream: &str) -> f64 {
        let out = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                &format!("{stream}:0"),
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok())
            .fold(0.0, f64::max)
    }

    fn probe_text(args: &[&str], path: &Path) -> String {
        let out = std::process::Command::new("ffprobe")
            .args(args)
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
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
        probe_queue_once();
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
            let out = Output::start(c, vec![rx.into()]).unwrap();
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
        probe_queue_once();
        let dir = test_dir("stop-report");
        let path = dir.join("clip.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx.into()]).unwrap();
        let events = out.handle().events();
        feed(&out, &tx, 8);
        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert!(report.frames_written > 0);
        assert_eq!(
            report.packets_dropped, 0,
            "a clean run loses no encoded packets"
        );
        assert_eq!(report.outcome(), StopOutcome::Stopped);
        assert!(report.gap_note.is_none());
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
        probe_queue_once();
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
        let out = Output::start(c, vec![rx.into()]).unwrap();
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
        let out = match Output::start(c, vec![rx.into()]) {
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
        probe_queue_once();
        let dir = test_dir("write-failure");
        let path = dir.join("first.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx.into()]).unwrap();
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
        let again = Output::start(small_config(second.clone()), vec![rx.into()]).unwrap();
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
        probe_queue_once();
        let dir = test_dir("av-drift");
        let path = dir.join("drift.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path), vec![rx.into()]).unwrap();
        let frames = 90;
        let started = Instant::now();
        let mut sent = 0;
        for _ in 0..frames {
            // Sound arrives by the clock, as a sound card's does. One block per turn of this loop would
            // be late whenever a busy machine oversleeps, and the lateness would be the test's own.
            // 1600 stereo sample frames is exactly 1/30 s at 48 kHz.
            let due = 1 + (started.elapsed().as_secs_f64() * 30.0) as u64;
            while sent < due {
                let _ = tx.send(Arc::new(vec![0f32; 1600 * 2]));
                sent += 1;
            }
            out.push_frame(&VideoFrame::solid(320, 180, [1, 2, 3, 255]));
            std::thread::sleep(Duration::from_millis(33));
        }
        let pushed = started.elapsed();
        // A full queue no longer owes frames (the timeline is wall-clock), but the writer may still
        // be draining: wait for it so the test measures drift, not a queue backlog.
        let deadline = Instant::now() + Duration::from_secs(5);
        while out.stats.frames_written.load(Ordering::Relaxed)
            + out.stats.frames_skipped.load(Ordering::Relaxed)
            < frames
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let report = out.stop_report();
        let drift = report.drift_ms.expect("audio and video both ran");
        println!(
            "A/V drift over {:.2} s: {drift:.1} ms",
            pushed.as_secs_f64()
        );
        // The measurement is now wall-clock span minus audio samples, so one or two frames of
        // scheduling jitter show up where `frames / fps` used to hide them. The product gate is
        // 150 ms (`tools/soak-app.ps1 -MaxRecordDriftMs`); the failure this test guards against is
        // the multi-second kind (the 20 s -> 9.7 s recording).
        assert!(drift.abs() <= 150.0, "A/V drift {drift:.1} ms");
        // Every picture is accounted for. A few are left out, and counted, while FFmpeg is still opening
        // on a slow machine.
        let skipped = out.stats.frames_skipped.load(Ordering::Relaxed);
        println!("{skipped} pictures skipped");
        assert_eq!(report.frames_written + skipped, frames);
        assert!(skipped <= frames / 4, "{skipped} of {frames} skipped");
        assert_eq!(report.audio_chunks_dropped, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop is bounded even when the muxer never exits on its own: FFmpeg is killed after
    /// `FILE_STOP_GRACE`, and the writer threads are detached after `STOP_JOIN_GRACE`. The fake muxer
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
            took <= FILE_STOP_GRACE + STOP_JOIN_GRACE + Duration::from_secs(1),
            "stop took {took:?}, bound {FILE_STOP_GRACE:?}"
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

    /// FFmpeg that is only slow to finish (the PC stands still) is waited for, not killed.
    #[test]
    fn a_recording_that_finishes_late_is_not_killed() {
        let dir = test_dir("stop-late");
        #[cfg(windows)]
        let fake = fake_muxer(
            &dir,
            "@echo off\r\necho %* | findstr /c:nullsrc >nul\r\nif not errorlevel 1 exit /b 0\r\nping -n 4 127.0.0.1 >nul\r\nexit /b 0\r\n",
        );
        #[cfg(unix)]
        let fake = fake_muxer(
            &dir,
            "case \"$*\" in *nullsrc*) exit 0;; esac\nexec sleep 3\n",
        );
        let mut c = small_config(dir.join("late.mkv"));
        c.ffmpeg = fake;
        let Ok(out) = Output::start(c, vec![]) else {
            eprintln!("skipping: cannot spawn the fake muxer");
            return;
        };
        let started = Instant::now();
        let report = out.stop_report();
        let took = started.elapsed();
        assert!(took > STOP_GRACE, "it was waited for: {took:?}");
        let error = report.error.unwrap_or_default();
        assert!(!error.contains("killed"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn report_with_drops(
        status: StopStatus,
        packets_dropped: u64,
        gap_note: Option<String>,
    ) -> StopReport {
        StopReport {
            status,
            bytes_written: 2048,
            bytes_piped: 4096,
            frames_written: 90,
            elapsed: Duration::from_secs(3),
            drift_ms: Some(1.5),
            audio_chunks_dropped: 0,
            packets_dropped,
            gap_note,
            error: None,
        }
    }

    /// E4's classification: a valid file with lost packets is its own outcome, not a clean stop and
    /// not a failed stop. The low-space guard is the *other* reading (`stopped-with-error`, a `disk`
    /// failure); the two sentences are asserted here.
    #[test]
    fn a_gapped_stop_is_its_own_outcome_and_not_a_clean_stop() {
        let clean = report_with_drops(StopStatus::Stopped, 0, None);
        assert_eq!(clean.outcome(), StopOutcome::Stopped);
        assert_eq!(clean.outcome().as_str(), "stopped");
        assert!(!clean.has_gaps(), "nothing was lost");
        assert!(clean.is_ok());

        let file = Target::File {
            path: PathBuf::from("clip.mkv"),
            format: RecordingFormat::Mkv,
        };
        let note = gap_note_for(&file, 4);
        assert_eq!(
            note,
            "the disk could not keep up: 4 encoded packets were lost, so the file is valid but has a gap"
        );
        let gapped = report_with_drops(StopStatus::Stopped, 4, Some(note));
        assert_eq!(gapped.outcome(), StopOutcome::StoppedWithGaps);
        assert_eq!(gapped.outcome().as_str(), "stopped-with-gaps");
        assert_eq!(
            gapped.outcome().phase(),
            OutputPhase::Stopped,
            "the file is valid: not a failed phase"
        );
        assert!(gapped.has_gaps());
        assert!(
            gapped.is_ok() && gapped.result().is_ok(),
            "a gapped file is not retried"
        );

        // Singular, and a stream names the network instead of the disk.
        assert_eq!(
            gap_note_for(&file, 1),
            "the disk could not keep up: 1 encoded packet was lost, so the file is valid but has a gap"
        );
        let stream_note = gap_note_for(
            &Target::Stream {
                url: "rtmp://example.test/live".into(),
            },
            2,
        );
        assert!(
            stream_note.contains("the network could not keep up"),
            "{stream_note}"
        );
        assert!(
            stream_note.contains("the stream lost pictures"),
            "{stream_note}"
        );

        // The low-space stop is a different outcome entirely.
        let mut full = clean.clone();
        full.status = StopStatus::StoppedWithError;
        full.error = Some("not enough space on the recording volume (12.0 MB free)".into());
        assert_eq!(full.outcome(), StopOutcome::StoppedWithError);
        assert_eq!(full.outcome().as_str(), "stopped-with-error");
    }

    /// The stop line is what a soak or a support log greps: it must name the count, say what kind of
    /// stop this was, and keep the gap apart from the low-space stop. A clean line says neither.
    #[test]
    fn the_stop_log_line_names_the_count_and_the_gap() {
        let clean = report_with_drops(StopStatus::Stopped, 0, None);
        let line = stop_log_line("file C:\\clips\\a.mkv", &clean, 2, StopEnding::Exited);
        assert!(
            line.starts_with("output stop: file C:\\clips\\a.mkv status=stopped"),
            "{line}"
        );
        assert!(line.contains("outcome=stopped"), "{line}");
        assert!(line.contains("packets_dropped=0"), "{line}");
        assert!(line.contains("audio_drops=0"), "{line}");
        assert!(!line.contains("could not keep up"), "{line}");
        assert!(!line.contains("low-space"), "{line}");

        let file = Target::File {
            path: PathBuf::from("clip.mkv"),
            format: RecordingFormat::Mkv,
        };
        let gapped = report_with_drops(StopStatus::Stopped, 12, Some(gap_note_for(&file, 12)));
        let line = stop_log_line("file C:\\clips\\a.mkv", &gapped, 2, StopEnding::Exited);
        assert!(line.contains("status=stopped"), "{line}");
        assert!(line.contains("outcome=stopped-with-gaps"), "{line}");
        assert!(line.contains("packets_dropped=12"), "{line}");
        assert!(
            line.contains("the disk could not keep up: 12 encoded packets were lost"),
            "{line}"
        );
        assert!(
            line.contains("not the low-space stop"),
            "the log must keep the two disk failures apart: {line}"
        );
        assert!(line.contains("nothing was truncated or deleted"), "{line}");
    }

    /// E4 end to end through the stop report: a muxer that refuses every Nth packet produces exactly
    /// that many `packets_dropped`, the report carries them, the outcome is the gap one and the file
    /// stays on disk. The audio counter is untouched (it counts mixer loss, not encoder packets).
    ///
    /// The fake sink models the consumer's `DropNewest` rule (`ConsumerSlot::push` in
    /// `ferrous-nvenc`, tested there): a packet that arrives while the muxer is behind is counted and
    /// thrown away. The real counter is `Consumer::dropped`; this crate only receives its samples.
    #[test]
    fn a_sink_that_refuses_every_nth_packet_reports_exactly_that_many_packets_dropped() {
        struct EveryNthSink {
            every: u64,
            offered: u64,
            dropped: u64,
        }
        impl EveryNthSink {
            fn offer(&mut self) -> bool {
                self.offered += 1;
                if self.offered.is_multiple_of(self.every) {
                    self.dropped += 1;
                    false
                } else {
                    true
                }
            }
        }

        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        probe_queue_once();
        let dir = test_dir("packet-gaps");
        let path = dir.join("gapped.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx.into()]).unwrap();
        feed(&out, &tx, 6);
        let mut sink = EveryNthSink {
            every: 3,
            offered: 0,
            dropped: 0,
        };
        for _ in 0..12 {
            sink.offer();
            // What the engine's drain does: publish the consumer's counter into the stats. The last
            // sample is the one a stop reads (the drain publishes it before its `done` flag).
            out.stats.set_packets_dropped(sink.dropped);
        }
        assert_eq!(sink.offered, 12);
        assert_eq!(sink.dropped, 4, "every third packet was refused");

        let report = out.stop_report();
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert_eq!(report.packets_dropped, 4);
        assert_eq!(report.outcome(), StopOutcome::StoppedWithGaps);
        assert!(report.is_ok(), "the file is valid; nothing is retried");
        assert_eq!(
            report.audio_chunks_dropped, 0,
            "the audio counter is a separate loss (mixer, not encoder)"
        );
        let note = report.gap_note.as_deref().unwrap_or_default();
        assert!(note.contains("the disk could not keep up"), "{note}");
        assert!(note.contains("4 encoded packets were lost"), "{note}");
        assert!(note.contains("valid but has a gap"), "{note}");
        let on_disk = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert!(
            on_disk > 0,
            "a gapped file is kept, not deleted or truncated"
        );
        assert_eq!(report.bytes_written, on_disk);
        let line = stop_log_line(&output_label(&out.target), &report, 0, StopEnding::Exited);
        assert!(line.contains("packets_dropped=4"), "{line}");
        assert!(line.contains("the disk could not keep up"), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A local TCP peer that accepts one connection and then **never reads**: a stream whose network
    /// went away while the socket stayed open. Returns `(port, stop flag, thread)`; set the flag to
    /// let the thread close the socket and finish.
    ///
    /// The accept is a bounded poll, never a bare `listener.accept()`: if FFmpeg exits or fails
    /// before it ever connects (a build without the muxer/protocol, a rejected argument), a bare
    /// accept blocks forever and the caller's `peer.join()` hangs the whole test binary — which is
    /// how two of these tests ate a 6-hour CI run on 2026-12-09. Polling keeps the stop flag able
    /// to end the thread in every case; the connection behaviour itself is unchanged.
    fn silent_tcp_peer() -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let peer = std::thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("test listener nonblocking");
            let client = loop {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                match listener.accept() {
                    Ok((client, _)) => break client,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            };
            // Accept, then stop reading: the kernel buffers fill and FFmpeg's write blocks,
            // exactly like a peer that vanished without an RST.
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = client.shutdown(Shutdown::Both);
        });
        (port, stop, peer)
    }

    /// A local TCP peer that drains everything until EOF: a healthy stream connection. Returns
    /// `(port, stop flag, thread)`; the flag ends the thread even if FFmpeg never connects (see
    /// [`silent_tcp_peer`] for why the accept must not block unboundedly).
    fn draining_tcp_peer() -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let peer = std::thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("test listener nonblocking");
            let mut client = loop {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                match listener.accept() {
                    Ok((client, _)) => break client,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            };
            let _ = client.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf = [0u8; 64 * 1024];
            loop {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                match client.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
        });
        (port, stop, peer)
    }

    /// A high-entropy frame (so an encoder produces enough data to fill a socket's buffers). The
    /// xorshift is allocation-free per pixel and deterministic per seed.
    fn noise_frame(width: u32, height: u32, seed: &mut u64) -> VideoFrame {
        let mut data = vec![0u8; (width * height * 4) as usize];
        for px in data.as_chunks_mut::<4>().0 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            px[0] = (*seed & 0xff) as u8;
            px[1] = ((*seed >> 8) & 0xff) as u8;
            px[2] = ((*seed >> 16) & 0xff) as u8;
            px[3] = 255;
        }
        VideoFrame::new(width, height, data)
    }

    /// A stream config pointed at a local TCP URL (the frame size small enough to encode quickly).
    fn stream_config(port: u16) -> OutputConfig {
        let mut c = cfg("libx264", ConversionMode::Ferrous);
        c.target = Target::Stream {
            url: format!("tcp://127.0.0.1:{port}"),
        };
        c.video = VideoSettings {
            base_width: 640,
            base_height: 360,
            output_width: 640,
            output_height: 360,
            fps: 30,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        };
        c
    }

    /// E7: a dead stream is ended by FFmpeg's own `-rw_timeout`, not by the file finalise grace. The
    /// local listener accepts and stops reading (a vanished peer); FFmpeg's socket write blocks and
    /// its timeout ends the stream. The stop names the timeout, not the kill.
    #[test]
    fn a_dead_stream_is_ended_by_the_socket_timeout_not_the_kill() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        // Warm the `-thread_queue_size` probe first: the app does it at engine start, and a cold
        // cache on a refusing build (the pinned CI FFmpeg) fails this first start at input open.
        probe_queue_once();
        let (port, stop_peer, peer) = silent_tcp_peer();
        let out = Output::start(stream_config(port), vec![]).unwrap();
        // High-entropy frames so the socket buffers actually fill (a solid colour can stay under
        // them for the whole run). The peer never reads after accepting.
        let mut seed = 0x1234_5678_9abc_def0u64;
        let feed_started = Instant::now();
        while feed_started.elapsed() < Duration::from_secs(12) && out.is_running() {
            out.push_frame(&noise_frame(640, 360, &mut seed));
            std::thread::sleep(Duration::from_millis(10));
        }
        let died_after = feed_started.elapsed();
        assert!(
            !out.is_running(),
            "the silent peer never ended the stream after {died_after:?}: the socket timeout did \
             not fire"
        );
        // FFmpeg's own timeout is 3 s; allow its start-up plus a margin for the first frames.
        assert!(
            died_after < STREAM_IO_TIMEOUT + Duration::from_secs(6),
            "the dead stream took {died_after:?} to end; the socket timeout is \
             {STREAM_IO_TIMEOUT:?}, the file kill is 15 s"
        );

        let stop_started = Instant::now();
        let report = out.stop_report();
        let stop_took = stop_started.elapsed();
        stop_peer.store(true, Ordering::Relaxed);
        let _ = peer.join();

        // The dead connection was already ended by FFmpeg, so Stop itself is prompt: far inside the
        // stream grace, and nowhere near the 15 s file kill.
        let bound = STREAM_STOP_GRACE + STOP_JOIN_GRACE + Duration::from_secs(1);
        assert!(
            stop_took < bound,
            "a dead stream's stop took {stop_took:?}, bound {bound:?} (the 15 s kill is not the \
             normal path)"
        );
        assert_eq!(report.status, StopStatus::StoppedWithError, "{report:?}");
        assert_eq!(out.failure_class(), Some(FailureClass::Network));
        let error = report.error.as_deref().unwrap_or_default();
        assert!(
            error.contains(&format!(
                "the stream's network I/O ended it (FFmpeg -rw_timeout {} ms",
                STREAM_IO_TIMEOUT.as_millis()
            )),
            "the stop must name the timeout: {error}"
        );
        assert!(
            !error.to_ascii_lowercase().contains("killed"),
            "the 15 s kill must not be the normal path: {error}"
        );
        let line = stop_log_line("stream", &report, 0, StopEnding::SocketTimeout);
        assert!(line.contains("ended=socket-timeout"), "{line}");
        assert!(line.contains("network I/O ended it"), "{line}");
        assert!(line.contains("did not wait out the kill"), "{line}");
    }

    /// E7: a healthy stream stops promptly and reports a clean stop — the socket timeout never fires.
    #[test]
    fn a_healthy_stream_stops_promptly() {
        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        // Warm the `-thread_queue_size` probe first (see the dead-stream test for why).
        probe_queue_once();
        let (port, stop_peer, peer) = draining_tcp_peer();
        let out = Output::start(stream_config(port), vec![]).unwrap();
        let frame = VideoFrame::solid(640, 360, [20, 60, 200, 255]);
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(800) {
            out.push_frame(&frame);
            std::thread::sleep(Duration::from_millis(33));
        }
        let stop_started = Instant::now();
        let report = out.stop_report();
        let stop_took = stop_started.elapsed();
        stop_peer.store(true, Ordering::Relaxed);
        let _ = peer.join();
        assert!(
            stop_took < Duration::from_secs(3),
            "a healthy stream took {stop_took:?} to stop"
        );
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert!(report.frames_written > 0);
        assert!(report.error.is_none(), "{:?}", report.error);
        let line = stop_log_line("stream", &report, 0, StopEnding::Exited);
        assert!(line.contains("ended=exited"), "{line}");
        assert!(!line.contains("network I/O ended it"), "{line}");
    }

    /// E7: the stop line distinguishes how the output ended — FFmpeg's socket path (the normal dead
    /// stream) from our last-resort kill — and only the kill says "killed".
    #[test]
    fn the_stop_line_names_the_socket_path_instead_of_the_kill() {
        let report = report_with_drops(StopStatus::StoppedWithError, 0, None);
        let timeout = stop_log_line("stream", &report, 0, StopEnding::SocketTimeout);
        assert!(timeout.contains("ended=socket-timeout"), "{timeout}");
        assert!(
            timeout.contains("network I/O ended it (FFmpeg -rw_timeout 3000 ms"),
            "{timeout}"
        );
        assert!(timeout.contains("did not wait out the kill"), "{timeout}");

        let killed = stop_log_line("stream", &report, 0, StopEnding::Killed);
        assert!(killed.contains("ended=killed"), "{killed}");
        assert!(killed.contains("killed (last resort)"), "{killed}");
        assert!(!killed.contains("network I/O ended it"), "{killed}");
    }

    /// E7 requirement: a local file target has no socket timeout in its arguments, a longer
    /// finalise grace than a stream, and a real recording still finalises with its bytes and a clean stop.
    #[test]
    fn a_file_target_keeps_its_grace_and_never_gets_a_socket_timeout() {
        let file = small_config("unused.mkv".into());
        let args = build_args(&file, &[5000]).join(" ");
        assert!(!args.contains("-rw_timeout"), "{args}");
        assert!(!args.contains("-timeout"), "{args}");
        assert_eq!(stop_grace_for(&file.target), FILE_STOP_GRACE);
        assert_eq!(
            stop_grace_for(&Target::Replay {
                dir: "ring".into(),
                segment_secs: 2,
                count: 4,
            }),
            STOP_GRACE
        );
        assert_eq!(
            stop_grace_for(&Target::Stream {
                url: "rtmp://host/app".into(),
            }),
            STREAM_STOP_GRACE
        );
        assert_eq!(
            STREAM_STOP_GRACE,
            STREAM_IO_TIMEOUT + Duration::from_secs(1)
        );

        if ffmpeg::command(Path::new("ffmpeg"))
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        probe_queue_once();
        let dir = test_dir("e7-file");
        let path = dir.join("unchanged.mkv");
        let (tx, rx) = crossbeam_channel::unbounded();
        let out = Output::start(small_config(path.clone()), vec![rx.into()]).unwrap();
        feed(&out, &tx, 6);
        let stop_started = Instant::now();
        let report = out.stop_report();
        let stop_took = stop_started.elapsed();
        assert!(
            stop_took < STOP_GRACE,
            "a file stop took {stop_took:?}; the file grace is {STOP_GRACE:?}"
        );
        assert_eq!(report.status, StopStatus::Stopped, "{report:?}");
        assert_eq!(
            report.bytes_written,
            std::fs::metadata(&path).unwrap().len()
        );
        assert_eq!(report.outcome(), StopOutcome::Stopped);
        assert_eq!(report.packets_dropped, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
