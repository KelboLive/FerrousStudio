//! Sources decoded by FFmpeg: media files/URLs and video capture devices
//! (DirectShow webcams and capture cards on Windows, V4L2 elsewhere).
//!
//! FFmpeg writes BGRA frames to stdout and, when the input has audio,
//! 48 kHz stereo f32 to a loopback TCP socket we listen on.
//!
//! This is the **CPU fallback** for media: every frame is decoded (hardware or software) and
//! downloaded/converted to BGRA, copied through a pipe and uploaded by the compositor. It stays the
//! path for formats Windows' Media Foundation cannot open (MKV, WebM, codecs without a Windows
//! decoder) and for `FERROUS_FFMPEG_MEDIA`/`FERROUS_FFMPEG_CAMERA`. Hardware-decoded media that can
//! stay on the GPU is published by `mfmedia.rs` (Media Foundation); there is no shared GPU frame on
//! this path because the picture crosses a process boundary as BGRA.

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ferrous_core::VideoFrame;
use ferrous_encode::ffmpeg;
use parking_lot::Mutex;

use crate::{AudioSink, Source};

/// What an FFmpeg-backed source reads: a media file or a capture device.
pub enum Input<'a> {
    Media {
        input: &'a str,
        looping: bool,
        hw_decode: bool,
        /// The canvas rate; 0 = unknown. `-r` is only added when the file is faster than this.
        fps: u32,
        /// The file's own video rate, from the probe (filled in by [`FfmpegSource::start`]).
        /// `None` when it couldn't be read.
        source_fps: Option<u32>,
    },
    Device {
        device: &'a str,
        resolution: Option<[u32; 2]>,
        /// The rate asked of the device (its own setting), through `-framerate`.
        fps: Option<u32>,
        /// Cap the rawvideo output to this rate (the canvas rate); 0 = the device's own.
        canvas_fps: u32,
        audio_device: Option<&'a str>,
    },
}

/// Bound on a network probe's I/O, in microseconds, so a dead URL cannot park the start thread.
/// Five seconds is well above the time a healthy endpoint needs to list its streams and well below
/// anything a user would sit through.
const PROBE_TIMEOUT_US: &str = "5000000";

/// The URL scheme of `input` (lowercase), when it has one.
///
/// A Windows path's drive letter is not a scheme: `C:/clips/http://a.mp4` has none, because the
/// scheme's own separator is `://` and a segment before it must be alphanumeric (plus `+`, `-`,
/// `.` — the RFC 3986 grammar).
fn url_scheme(input: &str) -> Option<String> {
    let (scheme, _) = input.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

/// Whether `scheme` reads over a network, i.e. whether a probe of it can hang on someone else's
/// server. `file` and the console protocols are deliberately absent.
fn is_network_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "http"
            | "https"
            | "hls"
            | "rtmp"
            | "rtmps"
            | "rtmpt"
            | "rtmpe"
            | "rtmpte"
            | "rtsp"
            | "rtsps"
            | "srt"
            | "udp"
            | "tcp"
            | "ftp"
            | "ftps"
            | "sftp"
    )
}

/// Input options that bound a network probe. Local files get none, so their probe is unchanged.
fn probe_timeout_args(input: &str) -> Vec<String> {
    let Some(scheme) = url_scheme(input) else {
        return Vec::new();
    };
    if !is_network_scheme(&scheme) {
        return Vec::new();
    }
    let mut a: Vec<String> = ["-rw_timeout", PROBE_TIMEOUT_US]
        .iter()
        .map(|s| s.to_string())
        .collect();
    match scheme.as_str() {
        // These protocols take a socket timeout of their own, in microseconds.
        // (RTSP's was called `-stimeout` once; FFmpeg 5 dropped that name, and refuses to start at all
        // with an option it does not know.)
        "http" | "https" | "hls" | "tcp" | "udp" | "srt" | "rtsp" | "rtsps" => {
            a.extend(["-timeout".into(), PROBE_TIMEOUT_US.into()]);
        }
        // RTMP's own timeout unit differs; `-rw_timeout` still bounds the generic I/O.
        _ => {}
    }
    a
}

/// What one `ffmpeg -i` listing says about a media input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MediaInfo {
    audio: bool,
    /// The video's frame rate.
    fps: Option<u32>,
    alpha: Alpha,
}

/// Whether a video has see-through parts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Alpha {
    #[default]
    None,
    /// In the picture itself: FFmpeg hands it over as it is.
    Plain,
    /// WebM keeps it beside the picture, and only this decoder reads it. The others, and Windows'
    /// own, show the picture as if nothing in it were see-through.
    Beside(&'static str),
}

/// Whether `input` is a video with see-through parts that only FFmpeg can show. Asks FFmpeg about the
/// kinds of file that can be one, and about no others.
pub(crate) fn needs_ffmpeg_for_alpha(ffmpeg_path: &Path, input: &str) -> bool {
    let kind = Path::new(input).extension().and_then(|e| e.to_str());
    kind.is_some_and(|e| e.eq_ignore_ascii_case("webm") || e.eq_ignore_ascii_case("mkv"))
        && url_scheme(input).is_none()
        && probe_media(ffmpeg_path, input).alpha != Alpha::None
}

fn probe_media(ffmpeg_path: &Path, input: &str) -> MediaInfo {
    let mut args: Vec<String> = ["-hide_banner", "-nostdin"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(probe_timeout_args(input));
    args.extend(["-i".to_string(), input.to_string()]);
    match said_within(ffmpeg::command(ffmpeg_path).args(args), PROBE_LIMIT) {
        Ok(text) => parse_stream_info(&text),
        Err(_) => MediaInfo::default(),
    }
}

/// The longest a look at an input may take, whatever FFmpeg makes of its own time limits. Some of its
/// protocols don't keep them, and a camera that is switched off must not leave it waiting for good.
const PROBE_LIMIT: Duration = Duration::from_secs(20);

/// Runs `command` and returns what it said on its error output, ending it after `limit`. What it had said
/// by then still counts.
fn said_within(command: &mut std::process::Command, limit: Duration) -> std::io::Result<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut said = child.stderr.take().expect("piped above");
    // Read as it comes: a full pipe would stop it from ever finishing.
    let reader = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = said.read_to_end(&mut text);
        text
    });
    let end = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let text = reader.join().unwrap_or_default();
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// How the first video stream keeps its transparency, if it has any.
fn parse_alpha(text: &str) -> Alpha {
    let mut lines = text.lines();
    let Some(video) = lines.find(|l| l.contains("Stream #") && l.contains("Video:")) else {
        return Alpha::None;
    };
    let about = video.split("Video:").nth(1).unwrap_or_default();
    // The tags of this stream only.
    let beside = lines
        .take_while(|l| !l.contains("Stream #"))
        .any(|l| match l.split_once(':') {
            Some((k, v)) => k.trim().eq_ignore_ascii_case("alpha_mode") && v.trim() == "1",
            None => false,
        });
    match about.split_whitespace().next().map(|c| c.trim_matches(',')) {
        Some("vp9") if beside => return Alpha::Beside("libvpx-vp9"),
        Some("vp8") if beside => return Alpha::Beside("libvpx"),
        _ => {}
    }
    let formats = [
        "yuva", "gbrap", "rgba", "bgra", "argb", "abgr", "ya8", "ya16",
    ];
    let plain = about
        .split(|c: char| c == ',' || c == '(' || c.is_whitespace())
        .any(|w| formats.iter().any(|f| w.starts_with(f)));
    if plain {
        Alpha::Plain
    } else {
        Alpha::None
    }
}

/// An input's streams, from FFmpeg's listing.
fn parse_stream_info(text: &str) -> MediaInfo {
    let audio = text
        .lines()
        .any(|l| l.contains("Stream #") && l.contains("Audio:"));
    MediaInfo {
        audio,
        fps: parse_video_fps(text),
        alpha: parse_alpha(text),
    }
}

/// The frame rate on the first video stream line (`"..., 1920x1080, 120 fps, 120 tbr, ..."`).
fn parse_video_fps(text: &str) -> Option<u32> {
    let line = text
        .lines()
        .find(|l| l.contains("Stream #") && l.contains("Video:"))?;
    let mut prev: Option<&str> = None;
    for tok in line.split(|c: char| c == ',' || c.is_whitespace()) {
        if tok.is_empty() {
            continue;
        }
        if tok == "fps" {
            let n: f64 = prev?.parse().ok()?;
            let rounded = n.round();
            return (n.is_finite() && rounded >= 1.0).then_some(rounded as u32);
        }
        prev = Some(tok);
    }
    None
}

/// How many times the loop list repeats the file. The source ends after the last one and is started again
/// (a single hitch), so this is hours of playback for any normal clip.
const LOOP_REPEATS: usize = 5000;

/// A looping file played with FFmpeg's `-stream_loop` hitches at every wrap: the decoder is flushed, and the
/// few frames it was holding back are lost (about 4 frames, 130 ms, measured on a 30 fps H.264 clip). The concat
/// demuxer instead keeps one decoder running over the file repeated back to back, with no gap.
/// Writes that list (a temporary `.ffconcat` file) for `input` and returns its path; `None` when `input`
/// isn't a local file, or is an image container the concat demuxer can't keep timestamps for.
fn loop_list(input: &str) -> Option<String> {
    let path = std::path::Path::new(input);
    if !path.is_file() || breaks_concat_loop(path) {
        return None;
    }
    let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // Forward slashes work on Windows too, and need no escaping; only a quote must be escaped.
    let name = abs
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
        .replace('\'', "'\\''");
    let mut hash = 0xcbf29ce484222325u64;
    for b in name.bytes() {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    let list = std::env::temp_dir().join(format!("ferrous-loop-{hash:016x}.ffconcat"));
    let line = format!("file '{name}'\n");
    let mut text = String::with_capacity(20 + line.len() * LOOP_REPEATS);
    text.push_str("ffconcat version 1.0\n");
    for _ in 0..LOOP_REPEATS {
        text.push_str(&line);
    }
    std::fs::write(&list, text).ok()?;
    Some(list.to_string_lossy().replace('\\', "/"))
}

/// The image containers whose demuxer can't keep timestamps across a concat loop: every repeat after the
/// first arrives with no valid timestamp and the decoder drops it, so the picture freezes (measured: a
/// looping animated WebP delivered 61 frames in 8 s with 78 dropped; a looping PNG the same). These get
/// FFmpeg's own `-stream_loop`, which loops them cleanly. GIF is not in the list: its loop measured clean.
fn breaks_concat_loop(path: &Path) -> bool {
    const IMAGES: [&str; 5] = ["webp", "png", "jpg", "jpeg", "bmp"];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGES.contains(&e.to_ascii_lowercase().as_str()))
}

/// Arguments for the input side.
pub fn input_args(input: &Input<'_>) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    match input {
        Input::Media {
            input,
            looping,
            hw_decode,
            fps,
            source_fps,
        } => {
            // Read at native speed, like playing it.
            a.push("-re".into());
            let list = if *looping { loop_list(input) } else { None };
            if *looping && list.is_none() {
                // Not a local file (a URL), or an image container the concat demuxer breaks:
                // FFmpeg's own loop, which hitches at the loop point on video but is clean here.
                a.extend(["-stream_loop".into(), "-1".into()]);
            }
            if *hw_decode {
                // Decode on the GPU where possible, but the rawvideo pipe forces an implicit
                // download + BGRA conversion: this route is a CPU picture by construction.
                a.extend(["-hwaccel".into(), "auto".into()]);
            }
            match list {
                Some(list) => a.extend([
                    "-f".into(),
                    "concat".into(),
                    "-safe".into(),
                    "0".into(),
                    "-i".into(),
                    list,
                ]),
                None => a.extend(["-i".into(), input.to_string()]),
            }
            // Only a file faster than the canvas is capped: `-r` would otherwise duplicate frames up to
            // the canvas rate, making the decoder and pipe do more work than the file itself needs.
            if *fps > 0 && source_fps.is_some_and(|source| source > *fps) {
                a.extend(["-r".into(), fps.to_string()]);
            }
        }
        Input::Device {
            device,
            resolution,
            fps,
            canvas_fps,
            audio_device,
        } => {
            #[cfg(windows)]
            a.extend([
                "-f".into(),
                "dshow".into(),
                "-rtbufsize".into(),
                "256M".into(),
            ]);
            #[cfg(not(windows))]
            a.extend(["-f".into(), "v4l2".into()]);
            if let Some([w, h]) = resolution {
                a.extend(["-video_size".into(), format!("{w}x{h}")]);
            }
            if let Some(f) = fps {
                a.extend(["-framerate".into(), f.to_string()]);
            }
            #[cfg(windows)]
            {
                let mut spec = format!("video={device}");
                if let Some(ad) = audio_device {
                    spec.push_str(&format!(":audio={ad}"));
                }
                a.extend(["-i".into(), spec]);
            }
            #[cfg(not(windows))]
            {
                let _ = audio_device;
                a.extend(["-i".into(), device.to_string()]);
            }
            // The device keeps its own rate (the `-framerate` above), but the canvas can't use more than
            // its own: let FFmpeg drop the excess before turning it into BGRA and piping it. When the
            // device's rate isn't set there is nothing to compare with, so it stays native.
            if *canvas_fps > 0 && fps.is_some_and(|f| *canvas_fps < f) {
                a.extend(["-r".into(), canvas_fps.to_string()]);
            }
        }
    }
    a
}

/// Inserts input seeking (`-ss` before `-i`) so a relaunch jumps to `seek`.
fn insert_seek(args: &mut Vec<String>, seek: Duration) {
    if seek <= Duration::ZERO {
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "-i") {
        args.insert(i, format!("{:.3}", seek.as_secs_f64()));
        args.insert(i, "-ss".into());
    }
}

/// Finds "WxH" in the rawvideo output stream line FFmpeg prints at startup.
pub fn parse_output_size(line: &str) -> Option<(u32, u32)> {
    if !(line.contains("Video: rawvideo") && line.contains("bgra")) {
        return None;
    }
    line.split(|c: char| c == ',' || c.is_whitespace())
        .find_map(|tok| {
            let (w, h) = tok.split_once('x')?;
            let w: u32 = w.parse().ok()?;
            let h: u32 = h.parse().ok()?;
            (w > 0 && h > 0).then_some((w, h))
        })
}

/// Reuses frame buffers. A new 8 MB buffer (1080p BGRA) for every frame meant allocating and zeroing about
/// 500 MB a second per source; instead, a frame that has been replaced is taken back once nothing else is
/// holding it (the engine may still be drawing from it for a moment) and its memory is read into again.
#[derive(Default)]
struct FramePool {
    free: Vec<Vec<u8>>,
    waiting: std::collections::VecDeque<Arc<Vec<u8>>>,
}

impl FramePool {
    /// A buffer of `len` bytes (contents are overwritten by the caller).
    fn take(&mut self, len: usize) -> Vec<u8> {
        for _ in 0..self.waiting.len() {
            let Some(a) = self.waiting.pop_front() else {
                break;
            };
            match Arc::try_unwrap(a) {
                Ok(v) => self.free.push(v),
                Err(a) => self.waiting.push_back(a),
            }
        }
        match self.free.pop() {
            Some(v) if v.len() == len => v,
            _ => vec![0u8; len],
        }
    }

    /// A replaced frame's data, to be reused once nobody else holds it.
    fn give_back(&mut self, data: Arc<Vec<u8>>) {
        // A few buffers at most: if the consumer holds on to more, the rest are simply freed.
        if self.waiting.len() < 6 {
            self.waiting.push_back(data);
        }
    }
}

/// Owned form of [`Input`], kept so a media source can relaunch FFmpeg after a seek or pause.
#[derive(Clone)]
enum OwnedInput {
    Media {
        input: String,
        looping: bool,
        hw_decode: bool,
        fps: u32,
        source_fps: Option<u32>,
    },
    Device {
        device: String,
        resolution: Option<[u32; 2]>,
        fps: Option<u32>,
        canvas_fps: u32,
        audio_device: Option<String>,
    },
}

impl OwnedInput {
    fn from_input(input: &Input<'_>) -> Self {
        match input {
            Input::Media {
                input,
                looping,
                hw_decode,
                fps,
                source_fps,
            } => Self::Media {
                input: input.to_string(),
                looping: *looping,
                hw_decode: *hw_decode,
                fps: *fps,
                source_fps: *source_fps,
            },
            Input::Device {
                device,
                resolution,
                fps,
                canvas_fps,
                audio_device,
            } => Self::Device {
                device: device.to_string(),
                resolution: *resolution,
                fps: *fps,
                canvas_fps: *canvas_fps,
                audio_device: audio_device.map(str::to_string),
            },
        }
    }

    fn to_input(&self) -> Input<'_> {
        match self {
            Self::Media {
                input,
                looping,
                hw_decode,
                fps,
                source_fps,
            } => Input::Media {
                input,
                looping: *looping,
                hw_decode: *hw_decode,
                fps: *fps,
                source_fps: *source_fps,
            },
            Self::Device {
                device,
                resolution,
                fps,
                canvas_fps,
                audio_device,
            } => Input::Device {
                device,
                resolution: *resolution,
                fps: *fps,
                canvas_fps: *canvas_fps,
                audio_device: audio_device.as_deref(),
            },
        }
    }
}

/// Shared state kept across relaunches (the picture and serial survive a seek).
struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    serial: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// A source driven by an FFmpeg subprocess.
pub struct FfmpegSource {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// Pictures delivered so far (see [`Source::frame_serial`]).
    serial: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    threads: Vec<JoinHandle<()>>,
    /// Devices are restarted by the engine when they die; finished files aren't.
    restart_on_exit: bool,
    /// How to relaunch a media file (devices have no playback controls).
    restart: Option<(std::path::PathBuf, OwnedInput, Option<AudioSink>)>,
    paused: Arc<AtomicBool>,
    /// Wall-clock start of the current run and the file position it started at.
    base: Arc<Mutex<(Instant, Duration)>>,
}

impl FfmpegSource {
    /// Starts FFmpeg for `input`, optionally forwarding audio.
    pub fn start(
        ffmpeg_path: &Path,
        input: Input<'_>,
        audio: Option<AudioSink>,
    ) -> anyhow::Result<Self> {
        Self::launch(ffmpeg_path, input, audio, Duration::ZERO, None)
    }

    /// Launches FFmpeg, reusing `shared` state when relaunching after a seek or pause.
    fn launch(
        ffmpeg_path: &Path,
        mut input: Input<'_>,
        audio: Option<AudioSink>,
        seek: Duration,
        shared: Option<Shared>,
    ) -> anyhow::Result<Self> {
        let restart_audio = audio.clone();
        let info = match &input {
            Input::Media { input, .. } => probe_media(ffmpeg_path, input),
            Input::Device { audio_device, .. } => MediaInfo {
                audio: audio_device.is_some(),
                ..Default::default()
            },
        };
        if let Input::Media { source_fps: sf, .. } = &mut input {
            *sf = info.fps;
        }
        let want_audio = audio.is_some() && info.audio;
        let restart_on_exit = matches!(
            input,
            Input::Device { .. } | Input::Media { looping: true, .. }
        );

        let listener = if want_audio {
            Some(TcpListener::bind("127.0.0.1:0")?)
        } else {
            None
        };
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "info", "-nostdin"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut from = input_args(&input);
        insert_seek(&mut from, seek);
        if let Alpha::Beside(decoder) = info.alpha {
            // Decoding on the graphics card would take the decoder's place.
            if let Some(i) = from.iter().position(|a| a == "-hwaccel") {
                from.drain(i..i + 2);
            }
            args.extend(["-c:v".to_string(), decoder.to_string()]);
        }
        args.extend(from);
        args.extend(
            [
                "-map", "0:v:0", "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        if let Some(l) = &listener {
            let port = l.local_addr()?.port();
            args.extend(
                ["-map", "0:a:0", "-f", "f32le", "-ar", "48000", "-ac", "2"]
                    .iter()
                    .map(|s| s.to_string()),
            );
            args.push(format!("tcp://127.0.0.1:{port}"));
        }
        log::info!("source: ffmpeg {}", args.join(" "));

        let mut child = ffmpeg::command(ffmpeg_path)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("couldn't launch FFmpeg: {e}"))?;
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let child = Arc::new(Mutex::new(Some(child)));

        let Shared {
            latest,
            serial,
            alive,
            stop,
        } = shared.unwrap_or_else(|| Shared {
            latest: Arc::default(),
            serial: Arc::new(AtomicU64::new(0)),
            alive: Arc::new(AtomicBool::new(true)),
            stop: Arc::new(AtomicBool::new(false)),
        });
        alive.store(true, Ordering::Relaxed);
        stop.store(false, Ordering::Relaxed);
        let (size_tx, size_rx) = crossbeam_channel::bounded::<(u32, u32)>(1);
        let errors: Arc<Mutex<Vec<String>>> = Arc::default();

        let log_thread = {
            let errors = errors.clone();
            thread::spawn(move || {
                // One call per line instead of one per byte: FFmpeg's progress output is a lot of bytes.
                let mut r = BufReader::new(stderr);
                let mut line = Vec::new();
                let mut in_output = false;
                let mut sent = false;
                loop {
                    line.clear();
                    match r.read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let l = String::from_utf8_lossy(&line)
                        .trim_end_matches(&['\r', '\n'][..])
                        .to_string();
                    if l.is_empty() {
                        continue;
                    }
                    if l.starts_with("Output #0") {
                        in_output = true;
                    }
                    if in_output && !sent {
                        if let Some(sz) = parse_output_size(&l) {
                            let _ = size_tx.send(sz);
                            sent = true;
                        }
                    }
                    let lower = l.to_ascii_lowercase();
                    if lower.contains("error")
                        || lower.contains("could not")
                        || lower.contains("no such")
                    {
                        let mut e = errors.lock();
                        e.push(l.trim().to_string());
                        if e.len() > 20 {
                            e.remove(0);
                        }
                    }
                }
            })
        };

        let video_thread = {
            let (latest, alive, stop, errors) =
                (latest.clone(), alive.clone(), stop.clone(), errors);
            let serial = serial.clone();
            thread::spawn(move || {
                let mut out = stdout;
                let Ok((w, h)) = size_rx.recv_timeout(Duration::from_secs(20)) else {
                    log::warn!(
                        "source never produced video: {}",
                        errors.lock().last().cloned().unwrap_or_default()
                    );
                    alive.store(false, Ordering::Relaxed);
                    return;
                };
                let len = (w * h * 4) as usize;
                let mut pool = FramePool::default();
                loop {
                    let mut buf = pool.take(len);
                    if out.read_exact(&mut buf).is_err() || stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(old) = latest.lock().replace(VideoFrame::new(w, h, buf)) {
                        pool.give_back(old.data);
                    }
                    serial.fetch_add(1, Ordering::Relaxed);
                }
                alive.store(false, Ordering::Relaxed);
            })
        };

        let mut threads = vec![log_thread, video_thread];
        if let (Some(listener), Some(sink)) = (listener, audio.filter(|_| want_audio)) {
            let stop = stop.clone();
            threads.push(thread::spawn(move || {
                let _ = listener.set_nonblocking(true);
                let deadline = Instant::now() + Duration::from_secs(20);
                let mut sock = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(_) if Instant::now() < deadline && !stop.load(Ordering::Relaxed) => {
                            thread::sleep(Duration::from_millis(20))
                        }
                        Err(_) => return,
                    }
                };
                let _ = sock.set_nonblocking(false);
                let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
                let mut bytes = vec![0u8; 480 * 2 * 4];
                let mut pending: Vec<u8> = Vec::new();
                let mut samples: Vec<f32> = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    match sock.read(&mut bytes) {
                        Ok(0) => break,
                        Ok(n) => {
                            pending.extend_from_slice(&bytes[..n]);
                            let whole = pending.len() / 8 * 8; // complete stereo frames
                            samples.clear();
                            samples.extend(
                                pending[..whole]
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                            );
                            pending.drain(..whole);
                            sink(&samples);
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => break,
                    }
                }
            }));
        }

        let restart = matches!(input, Input::Media { .. }).then(|| {
            (
                ffmpeg_path.to_path_buf(),
                OwnedInput::from_input(&input),
                restart_audio,
            )
        });
        Ok(Self {
            latest,
            serial,
            alive,
            stop,
            child,
            threads,
            restart_on_exit,
            restart,
            paused: Arc::new(AtomicBool::new(false)),
            base: Arc::new(Mutex::new((Instant::now(), seek))),
        })
    }

    /// Current file position, from the run's start plus the seek it began at.
    fn position(&self) -> Duration {
        let (started, base) = *self.base.lock();
        if self.paused.load(Ordering::Relaxed) {
            base
        } else {
            base + started.elapsed()
        }
    }

    /// Stops the current FFmpeg run and joins its threads, keeping shared state.
    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(child) = self.child.lock().as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }

    fn relaunch(&mut self, seek: Duration) -> bool {
        let Some((path, owned, audio)) = self.restart.clone() else {
            return false;
        };
        self.halt();
        let shared = Shared {
            latest: self.latest.clone(),
            serial: self.serial.clone(),
            alive: self.alive.clone(),
            stop: self.stop.clone(),
        };
        match Self::launch(&path, owned.to_input(), audio, seek, Some(shared)) {
            Ok(mut next) => {
                self.child = std::mem::replace(&mut next.child, Arc::new(Mutex::new(None)));
                self.threads = std::mem::take(&mut next.threads);
                self.restart_on_exit = next.restart_on_exit;
                self.restart = next.restart.take();
                self.base = std::mem::replace(
                    &mut next.base,
                    Arc::new(Mutex::new((Instant::now(), Duration::ZERO))),
                );
                self.paused.store(false, Ordering::Relaxed);
                true
            }
            Err(e) => {
                log::warn!("media relaunch failed: {e}");
                false
            }
        }
    }
}

impl Source for FfmpegSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        self.latest.lock().clone()
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(self.serial.load(Ordering::Relaxed))
    }

    fn is_alive(&self) -> bool {
        // A user pause stops the subprocess on purpose: not a death the engine should recreate.
        self.paused.load(Ordering::Relaxed)
            || !self.restart_on_exit
            || self.alive.load(Ordering::Relaxed)
    }

    fn media_control(&mut self, control: crate::MediaControl) -> bool {
        if self.restart.is_none() {
            return false;
        }
        match control {
            crate::MediaControl::TogglePause => {
                if self.paused.load(Ordering::Relaxed) {
                    let at = self.position();
                    self.relaunch(at)
                } else {
                    let at = self.position();
                    self.halt();
                    self.paused.store(true, Ordering::Relaxed);
                    *self.base.lock() = (Instant::now(), at);
                    true
                }
            }
            crate::MediaControl::Seek(target) => self.relaunch(target),
            crate::MediaControl::Restart => self.relaunch(Duration::ZERO),
        }
    }

    fn media_state(&self) -> Option<crate::MediaState> {
        self.restart.as_ref()?;
        Some(crate::MediaState {
            position: self.position(),
            duration: None,
            paused: self.paused.load(Ordering::Relaxed),
        })
    }

    fn pids(&self) -> Vec<u32> {
        self.child
            .lock()
            .as_ref()
            .map(|child| vec![child.id()])
            .unwrap_or_default()
    }
}

impl Drop for FfmpegSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(child) = self.child.lock().as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Video capture devices: DirectShow names on Windows, `/dev/video*` elsewhere.
pub fn list_video_devices(ffmpeg_path: &Path) -> Vec<String> {
    list_devices(ffmpeg_path).0
}

/// DirectShow audio devices (for capture cards' audio). Empty off Windows.
pub fn list_audio_devices(ffmpeg_path: &Path) -> Vec<String> {
    list_devices(ffmpeg_path).1
}

fn list_devices(ffmpeg_path: &Path) -> (Vec<String>, Vec<String>) {
    #[cfg(windows)]
    {
        let out = ffmpeg::command(ffmpeg_path)
            .args([
                "-hide_banner",
                "-list_devices",
                "true",
                "-f",
                "dshow",
                "-i",
                "dummy",
            ])
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(o) => parse_dshow_devices(&String::from_utf8_lossy(&o.stderr)),
            Err(_) => (Vec::new(), Vec::new()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = ffmpeg_path;
        let mut v: Vec<String> = std::fs::read_dir("/dev")
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.path().display().to_string())
                    .filter(|p| p.starts_with("/dev/video"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        (v, Vec::new())
    }
}

/// Parses `ffmpeg -list_devices true -f dshow -i dummy` output (both the
/// FFmpeg 4.x section style and the 5.x+ "(video)"/"(audio)" suffix style).
pub fn parse_dshow_devices(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut video, mut audio) = (Vec::new(), Vec::new());
    let mut section = 0; // 0 unknown, 1 video, 2 audio
    for line in text.lines() {
        let body = line.split_once(']').map(|(_, b)| b).unwrap_or(line).trim();
        if body.starts_with("DirectShow video devices") {
            section = 1;
            continue;
        }
        if body.starts_with("DirectShow audio devices") {
            section = 2;
            continue;
        }
        if body.starts_with("Alternative name") || !body.starts_with('"') {
            continue;
        }
        let Some(end) = body[1..].find('"') else {
            continue;
        };
        let name = body[1..1 + end].to_string();
        let rest = &body[2 + end..];
        let kind = if rest.contains("(video)") {
            1
        } else if rest.contains("(audio)") {
            2
        } else {
            section
        };
        match kind {
            1 => video.push(name),
            2 => audio.push(name),
            _ => {}
        }
    }
    (video, audio)
}

#[cfg(test)]
mod tests {

    /// An option FFmpeg does not know makes it stop before it looks at the address, and the source
    /// then plays without sound. Nothing listens at these addresses; only the refusal matters.
    #[test]
    fn ffmpeg_knows_every_option_an_address_is_probed_with() {
        for scheme in ["http", "tcp", "udp", "srt", "rtsp", "rtmp"] {
            let mut args = probe_timeout_args(&format!("{scheme}://127.0.0.1:1/x"));
            for t in args.iter_mut().filter(|a| *a == PROBE_TIMEOUT_US) {
                *t = "100000".into();
            }
            let said = said_within(
                ffmpeg::command(Path::new("ffmpeg"))
                    .args(["-hide_banner", "-nostdin"])
                    .args(&args)
                    .args(["-i", &format!("{scheme}://127.0.0.1:1/x")]),
                Duration::from_secs(5),
            );
            let Ok(said) = said else {
                eprintln!("SKIP: ffmpeg not found");
                return;
            };
            assert!(!said.contains("Unrecognized option"), "{scheme}: {said}");
        }
    }

    #[test]
    fn insert_seek_places_ss_before_i() {
        let mut args = vec!["-re".into(), "-i".into(), "clip.mp4".into()];
        insert_seek(&mut args, Duration::from_secs_f64(12.5));
        assert_eq!(args, vec!["-re", "-ss", "12.500", "-i", "clip.mp4"]);
        let mut args = vec!["-re".into(), "-i".into(), "clip.mp4".into()];
        insert_seek(&mut args, Duration::ZERO);
        assert_eq!(args, vec!["-re", "-i", "clip.mp4"]);
    }

    /// A UDP address nobody sends to: FFmpeg listens there for ever if it is let.
    #[test]
    fn a_look_at_an_input_ends_even_when_ffmpeg_does_not() {
        let started = Instant::now();
        let said = said_within(
            ffmpeg::command(Path::new("ffmpeg")).args([
                "-hide_banner",
                "-nostdin",
                "-i",
                "udp://127.0.0.1:47999",
            ]),
            Duration::from_secs(1),
        );
        if said.is_err() {
            eprintln!("SKIP: ffmpeg not found");
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn frame_pool_reuses_buffers_once_released() {
        let mut pool = FramePool::default();
        let mut a = pool.take(16);
        a[0] = 7;
        let ptr = a.as_ptr();
        let shared = Arc::new(a);
        let held = shared.clone();
        pool.give_back(shared);
        // Still held elsewhere: a fresh buffer, and the old one keeps waiting.
        let fresh = pool.take(16);
        assert_ne!(fresh.as_ptr(), ptr);
        drop(held);
        // Released: the same memory comes back.
        let again = pool.take(16);
        assert_eq!(again.as_ptr(), ptr);
        drop(fresh);
        // A different size is never reused.
        pool.give_back(Arc::new(again));
        assert_eq!(pool.take(32).len(), 32);
    }

    #[test]
    fn looping_local_files_use_the_gapless_concat_loop() {
        let dir = std::env::temp_dir().join(format!("ferrous-loop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("it's a clip.mp4");
        std::fs::write(&clip, b"x").unwrap();
        let a = input_args(&Input::Media {
            input: clip.to_str().unwrap(),
            looping: true,
            hw_decode: false,
            fps: 0,
            source_fps: Some(30),
        });
        assert!(a.windows(2).any(|w| w == ["-f", "concat"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "-stream_loop"));
        assert!(
            a.iter().any(|x| x == "-re"),
            "played at native speed: {a:?}"
        );
        assert!(!a.iter().any(|x| x == "-r"), "native rate kept: {a:?}");
        let list = std::fs::read_to_string(a.last().unwrap()).unwrap();
        assert!(list.starts_with("ffconcat version 1.0\n"));
        assert_eq!(list.lines().count(), 1 + LOOP_REPEATS);
        assert!(
            list.contains("it'\\''s a clip.mp4"),
            "the quote must be escaped"
        );
        // A URL, or a missing file, keeps FFmpeg's own loop; a one-shot file isn't looped at all.
        let url = input_args(&Input::Media {
            input: "http://example.com/a.mp4",
            looping: true,
            hw_decode: false,
            fps: 0,
            source_fps: None,
        });
        assert!(url.iter().any(|x| x == "-stream_loop"));
        let once = input_args(&Input::Media {
            input: clip.to_str().unwrap(),
            looping: false,
            hw_decode: false,
            fps: 0,
            source_fps: Some(30),
        });
        assert!(!once.iter().any(|x| x == "concat" || x == "-stream_loop"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_containers_loop_with_ffmpeg_not_the_concat_demuxer() {
        let dir = std::env::temp_dir().join(format!("ferrous-img-loop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The concat demuxer drops every repeat of an image container (measured on a real animated
        // WebP: 61 frames in 8 s, 78 dropped — the picture freezes), so these loop with FFmpeg's
        // own `-stream_loop` instead, which measured clean on the same file.
        for name in [
            "anim.webp",
            "still.png",
            "photo.jpg",
            "photo.jpeg",
            "photo.bmp",
        ] {
            let f = dir.join(name);
            std::fs::write(&f, b"x").unwrap();
            let a = input_args(&Input::Media {
                input: f.to_str().unwrap(),
                looping: true,
                hw_decode: false,
                fps: 0,
                source_fps: Some(15),
            });
            assert!(
                a.iter().any(|x| x == "-stream_loop"),
                "{name} must not use the concat demuxer: {a:?}"
            );
            assert!(
                !a.windows(2).any(|w| w == ["-f", "concat"]),
                "{name}: {a:?}"
            );
        }
        // GIF keeps the gapless concat loop: its loop measured clean, and the concat list is the
        // better choice wherever it works.
        let gif = dir.join("fun.gif");
        std::fs::write(&gif, b"x").unwrap();
        let a = input_args(&Input::Media {
            input: gif.to_str().unwrap(),
            looping: true,
            hw_decode: false,
            fps: 0,
            source_fps: Some(15),
        });
        assert!(a.windows(2).any(|w| w == ["-f", "concat"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "-stream_loop"), "{a:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_is_capped_only_above_the_canvas_rate() {
        let capped = input_args(&Input::Media {
            input: "clip.mp4",
            looping: false,
            hw_decode: false,
            fps: 60,
            source_fps: Some(120),
        });
        assert!(
            capped.windows(2).any(|w| w == ["-r", "60"]),
            "a 120 fps file must not be decoded and piped at 120 fps: {capped:?}"
        );
        // A file at or below the canvas keeps its own rate: `-r` would only duplicate frames up to 60.
        for source in [24, 30, 60] {
            let native = input_args(&Input::Media {
                input: "clip.mp4",
                looping: false,
                hw_decode: false,
                fps: 60,
                source_fps: Some(source),
            });
            assert!(
                !native.iter().any(|x| x == "-r"),
                "{source} fps on a 60 fps canvas must stay native: {native:?}"
            );
            assert!(native.iter().any(|x| x == "-re"), "{native:?}");
        }
        // An unknown rate (or an unknown canvas) can't be compared, so nothing is capped.
        let unknown = input_args(&Input::Media {
            input: "clip.mp4",
            looping: false,
            hw_decode: false,
            fps: 60,
            source_fps: None,
        });
        assert!(!unknown.iter().any(|x| x == "-r"), "{unknown:?}");
        let no_canvas = input_args(&Input::Media {
            input: "clip.mp4",
            looping: false,
            hw_decode: false,
            fps: 0,
            source_fps: Some(120),
        });
        assert!(!no_canvas.iter().any(|x| x == "-r"), "{no_canvas:?}");
    }

    #[test]
    fn parses_audio_and_video_rate_from_the_probe() {
        let text = r#"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Stream #0:0[0x1](und): Video: h264 (High), yuv420p(tv, bt709), 1920x1080, 29.97 fps, 29.97 tbr, 15360 tbn
  Stream #0:1[0x2](und): Audio: aac (LC), 48000 Hz, stereo, fltp, 128 kb/s"#;
        let info = |audio, fps| MediaInfo {
            audio,
            fps,
            ..Default::default()
        };
        assert_eq!(parse_stream_info(text), info(true, Some(30)));
        let silent = "  Stream #0:0: Video: h264, yuv420p, 1280x720, 120 fps, 120 tbr";
        assert_eq!(parse_stream_info(silent), info(false, Some(120)));
        assert_eq!(
            parse_stream_info("  Stream #0:1: Audio: aac, 48000 Hz, stereo"),
            info(true, None)
        );
    }

    #[test]
    fn a_see_through_video_is_recognised() {
        let vp9 = "  Stream #0:0: Video: vp9 (Profile 0), yuv420p(tv), 128x128, 30 fps\n    Metadata:\n      alpha_mode      : 1\n  Stream #0:1: Audio: opus";
        assert_eq!(parse_alpha(vp9), Alpha::Beside("libvpx-vp9"));
        let mkv = "  Stream #0:0: Video: vp8, yuv420p, 128x128\n      ALPHA_MODE      : 1";
        assert_eq!(parse_alpha(mkv), Alpha::Beside("libvpx"));
        let mov =
            "  Stream #0:0: Video: prores (4444) (ap4h / 0x68), yuva444p12le(tv, bt709), 1920x1080";
        assert_eq!(parse_alpha(mov), Alpha::Plain);
        let plain = "  Stream #0:0: Video: vp9 (Profile 0), yuv420p(tv), 128x128, 30 fps";
        assert_eq!(parse_alpha(plain), Alpha::None);
        assert_eq!(parse_alpha("nothing"), Alpha::None);
    }

    /// The whole way: a WebM that is see-through on the right arrives see-through on the right.
    #[test]
    fn a_see_through_webm_stays_see_through() {
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        let clip = std::env::temp_dir().join(format!("ferrous-alpha-{}.webm", std::process::id()));
        let made = ffmpeg::command(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=red:s=64x64:r=30:d=2,format=yuva420p,geq=lum='p(X,Y)':cb='p(X,Y)':cr='p(X,Y)':a='if(lt(X,32),255,0)'")
            .args(["-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("no FFmpeg with VP9 here: skipped");
            return;
        }
        let path = clip.to_string_lossy();
        assert!(needs_ffmpeg_for_alpha(&ffmpeg, &path));
        let input = Input::Media {
            input: &path,
            looping: false,
            hw_decode: true,
            fps: 60,
            source_fps: None,
        };
        let mut source = FfmpegSource::start(&ffmpeg, input, None).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let frame = loop {
            if let Some(f) = source.latest_frame() {
                break f;
            }
            assert!(std::time::Instant::now() < until, "no picture");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let alpha = |x: usize| frame.data[(32 * frame.width as usize + x) * 4 + 3];
        assert!(
            alpha(8) > 240 && alpha(56) < 15,
            "{} {}",
            alpha(8),
            alpha(56)
        );
        drop(source);
        let _ = std::fs::remove_file(&clip);
    }

    #[test]
    fn a_network_probe_is_bounded_and_a_local_one_is_unchanged() {
        // A network input gets the generic I/O bound, plus the protocol's own socket timeout.
        let http = probe_timeout_args("https://example.invalid/live.m3u8");
        assert!(
            http.windows(2)
                .any(|w| w == ["-rw_timeout", PROBE_TIMEOUT_US]),
            "{http:?}"
        );
        assert!(
            http.windows(2).any(|w| w == ["-timeout", PROBE_TIMEOUT_US]),
            "{http:?}"
        );
        // RTMP has none of its own (there `-timeout` means "wait for somebody to connect").
        let rtsp = probe_timeout_args("rtsp://cam.local/stream1");
        assert!(rtsp.windows(2).any(|w| w == ["-timeout", PROBE_TIMEOUT_US]));
        let rtmp = probe_timeout_args("rtmp://ingest/live/key");
        assert_eq!(rtmp, ["-rw_timeout", PROBE_TIMEOUT_US]);
        // Local files, and a path that merely contains a URL, get nothing: their probe is unchanged.
        assert!(probe_timeout_args("C:/clips/take-3.mkv").is_empty());
        assert!(probe_timeout_args(r"\\nas\clips\take-3.mkv").is_empty());
        assert!(probe_timeout_args("C:/clips/http://a.mp4").is_empty());
    }

    #[test]
    fn device_is_capped_to_the_canvas_rate() {
        let capped = input_args(&Input::Device {
            device: "HD Pro Webcam C920",
            resolution: Some([1920, 1080]),
            fps: Some(60),
            canvas_fps: 30,
            audio_device: None,
        });
        assert!(
            capped.windows(2).any(|w| w == ["-framerate", "60"]),
            "the device is still asked for its own rate: {capped:?}"
        );
        assert!(
            capped.windows(2).any(|w| w == ["-r", "30"]),
            "a 60 fps device on a 30 fps canvas must be capped: {capped:?}"
        );
        // A device at or below the canvas keeps its rate: no need for FFmpeg to repeat frames.
        let native = input_args(&Input::Device {
            device: "HD Pro Webcam C920",
            resolution: None,
            fps: Some(30),
            canvas_fps: 60,
            audio_device: None,
        });
        assert!(!native.iter().any(|x| x == "-r"), "{native:?}");
        // Unset device rate or canvas: nothing to cap against.
        let unknown = input_args(&Input::Device {
            device: "HD Pro Webcam C920",
            resolution: None,
            fps: None,
            canvas_fps: 30,
            audio_device: None,
        });
        assert!(!unknown.iter().any(|x| x == "-r"), "{unknown:?}");
    }

    use super::*;

    #[test]
    fn parses_dshow_new_and_old() {
        let new = r#"[dshow @ 000001f8] "HD Pro Webcam C920" (video)
[dshow @ 000001f8]   Alternative name "@device_pnp_\\?\usb#vid_046d"
[dshow @ 000001f8] "Elgato Game Capture HD" (video)
[dshow @ 000001f8] "Microphone (HD Pro Webcam C920)" (audio)
[dshow @ 000001f8]   Alternative name "@device_cm_{33D9A762}""#;
        let (v, a) = parse_dshow_devices(new);
        assert_eq!(v, vec!["HD Pro Webcam C920", "Elgato Game Capture HD"]);
        assert_eq!(a, vec!["Microphone (HD Pro Webcam C920)"]);

        let old = "[dshow @ 0x1] DirectShow video devices (some may be both video and audio devices)\n[dshow @ 0x1]  \"USB Camera\"\n[dshow @ 0x1] DirectShow audio devices\n[dshow @ 0x1]  \"Line In\"\n";
        let (v, a) = parse_dshow_devices(old);
        assert_eq!(v, vec!["USB Camera"]);
        assert_eq!(a, vec!["Line In"]);
    }

    #[test]
    fn parses_output_size() {
        let l = "  Stream #0:0: Video: rawvideo (BGRA / 0x41524742), bgra(pc, gbr/unknown/unknown, progressive), 1280x720 [SAR 1:1 DAR 16:9], q=2-31, 884736 kb/s, 30 fps";
        assert_eq!(parse_output_size(l), Some((1280, 720)));
        assert_eq!(
            parse_output_size("Stream #0:0: Video: h264, yuv420p, 1920x1080"),
            None
        );
    }
}
