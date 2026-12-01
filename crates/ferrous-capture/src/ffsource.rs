//! Sources decoded by FFmpeg: media files/URLs and video capture devices
//! (DirectShow webcams and capture cards on Windows, V4L2 elsewhere).
//!
//! FFmpeg writes BGRA frames to stdout and, when the input has audio,
//! 48 kHz stereo f32 to a loopback TCP socket we listen on.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ferrous_core::{FramePool, VideoFrame};
use ferrous_encode::ffmpeg;
use parking_lot::Mutex;

use crate::{AudioSink, Source};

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

/// Bound on the probe's network I/O, in microseconds, so a dead URL can't park the start thread for minutes.
const PROBE_TIMEOUT_US: &str = "5000000";

/// The URL scheme of `input` (lowercase), when it has one.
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
        // These protocols take a socket timeout in microseconds.
        "http" | "https" | "hls" | "tcp" | "udp" | "srt" => {
            a.extend(["-timeout".into(), PROBE_TIMEOUT_US.into()]);
        }
        "rtsp" | "rtsps" => a.extend(["-stimeout".into(), PROBE_TIMEOUT_US.into()]),
        // RTMP's own timeout unit differs; `-rw_timeout` still bounds the generic I/O.
        _ => {}
    }
    a
}

/// The command-line arguments for the `ffmpeg -i` stream probe.
fn probe_args(input: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-nostdin"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.extend(probe_timeout_args(input));
    a.extend(["-i".into(), input.to_string()]);
    a
}

/// Whether a media input has an audio stream and its video frame rate, from one `ffmpeg -i` listing.
fn probe_media(ffmpeg_path: &Path, input: &str) -> (bool, Option<u32>) {
    let out = ffmpeg::command(ffmpeg_path)
        .args(probe_args(input))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) => parse_stream_info(&String::from_utf8_lossy(&o.stderr)),
        Err(_) => (false, None),
    }
}

/// An input's audio presence and video rate, from FFmpeg's stream listing.
fn parse_stream_info(text: &str) -> (bool, Option<u32>) {
    let audio = text
        .lines()
        .any(|l| l.contains("Stream #") && l.contains("Audio:"));
    (audio, parse_video_fps(text))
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

/// The temporary concat list's path and expected contents for `input`; `None` when `input` isn't a local file.
fn loop_list_target(input: &str) -> Option<(PathBuf, String)> {
    let path = Path::new(input);
    if !path.is_file() {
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
    Some((list, text))
}

/// Writes the concat list only when its contents don't already match; returns whether it wrote the file.
fn write_loop_list(list: &Path, text: &str) -> std::io::Result<bool> {
    match std::fs::read(list) {
        Ok(existing) if existing == text.as_bytes() => Ok(false),
        _ => {
            std::fs::write(list, text)?;
            Ok(true)
        }
    }
}

/// A looping file played with FFmpeg's `-stream_loop` hitches at every wrap: the decoder is flushed, and the
/// few frames it was holding back are lost (about 4 frames, 130 ms, measured on a 30 fps H.264 clip). The concat
/// demuxer instead keeps one decoder running over the file repeated back to back, with no gap.
/// Writes that list (a temporary `.ffconcat` file) for `input` and returns its path; `None` when `input`
/// isn't a local file.
fn loop_list(input: &str) -> Option<String> {
    let (list, text) = loop_list_target(input)?;
    write_loop_list(&list, &text).ok()?;
    Some(list.to_string_lossy().replace('\\', "/"))
}

#[derive(Default)]
struct LoopFile {
    refs: usize,
    /// Whether this process created the file. A list that was already on disk is left alone on drop:
    /// another process may be using it.
    owned: bool,
}

fn loop_files() -> &'static Mutex<HashMap<PathBuf, LoopFile>> {
    static FILES: OnceLock<Mutex<HashMap<PathBuf, LoopFile>>> = OnceLock::new();
    FILES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Keeps one concat list alive for a source and removes it when the last source using it drops.
struct LoopListGuard {
    path: PathBuf,
}

impl LoopListGuard {
    fn acquire(input: &str) -> Option<Self> {
        let (path, text) = loop_list_target(input)?;
        let existed = path.exists();
        write_loop_list(&path, &text).ok()?;
        let mut files = loop_files().lock();
        match files.get_mut(&path) {
            Some(entry) => entry.refs += 1,
            None => {
                files.insert(
                    path.clone(),
                    LoopFile {
                        refs: 1,
                        owned: !existed,
                    },
                );
            }
        }
        Some(Self { path })
    }
}

impl Drop for LoopListGuard {
    fn drop(&mut self) {
        let remove = {
            let mut files = loop_files().lock();
            match files.get_mut(&self.path) {
                Some(entry) => {
                    entry.refs = entry.refs.saturating_sub(1);
                    if entry.refs == 0 {
                        let remove = entry.owned;
                        files.remove(&self.path);
                        remove
                    } else {
                        false
                    }
                }
                None => false,
            }
        };
        if remove {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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
                // Not a local file (a URL): FFmpeg's own loop, which hitches at the loop point.
                a.extend(["-stream_loop".into(), "-1".into()]);
            }
            if *hw_decode {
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

/// Reuses frame buffers: [`ferrous_core::FramePool`] hands a replaced frame's memory back for the next
/// `read_exact` (see [`FramePool::take_uninit`]), so a 1080p stream doesn't allocate and zero 8 MB per frame.
pub struct FfmpegSource {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Child>>,
    threads: Vec<JoinHandle<()>>,
    /// Devices are restarted by the engine when they die; finished files aren't.
    restart_on_exit: bool,
    /// Removes the looping concat list this source created, once no live source uses it.
    _loop_list: Option<LoopListGuard>,
}

impl FfmpegSource {
    pub fn start(
        ffmpeg_path: &Path,
        mut input: Input<'_>,
        audio: Option<AudioSink>,
    ) -> anyhow::Result<Self> {
        let (has_audio, source_fps) = match &input {
            Input::Media { input, .. } => probe_media(ffmpeg_path, input),
            Input::Device { audio_device, .. } => (audio_device.is_some(), None),
        };
        if let Input::Media { source_fps: sf, .. } = &mut input {
            *sf = source_fps;
        }
        let want_audio = audio.is_some() && has_audio;
        let restart_on_exit = matches!(
            input,
            Input::Device { .. } | Input::Media { looping: true, .. }
        );
        // Held until drop so the concat file is reused across starts and removed by its last owner.
        let loop_list = match &input {
            Input::Media {
                input,
                looping: true,
                ..
            } => LoopListGuard::acquire(input),
            _ => None,
        };

        let listener = if want_audio {
            Some(TcpListener::bind("127.0.0.1:0")?)
        } else {
            None
        };
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "info", "-nostdin"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(input_args(&input));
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
        let child = Arc::new(Mutex::new(child));

        let latest: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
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
                (latest.clone(), alive.clone(), stop.clone(), errors.clone());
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
                    // SAFETY: `read_exact` overwrites the whole buffer before it is read.
                    let mut buf = unsafe { pool.take_uninit(len) };
                    if out.read_exact(&mut buf).is_err() || stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(old) = latest.lock().replace(VideoFrame::new(w, h, buf)) {
                        pool.track(&old);
                    }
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

        Ok(Self {
            latest,
            alive,
            stop,
            child,
            threads,
            restart_on_exit,
            _loop_list: loop_list,
        })
    }
}

impl Source for FfmpegSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        self.latest.lock().clone()
    }

    fn is_alive(&self) -> bool {
        !self.restart_on_exit || self.alive.load(Ordering::Relaxed)
    }

    fn pids(&self) -> Vec<u32> {
        vec![self.child.lock().id()]
    }
}

impl Drop for FfmpegSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.lock().kill();
        let _ = self.child.lock().wait();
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
    #[test]
    fn frame_pool_reuses_buffers_once_released() {
        let mut pool = FramePool::default();
        let mut a = pool.take(16).0;
        a[0] = 7;
        let ptr = a.as_ptr();
        let shared = Arc::new(a);
        let held = shared.clone();
        pool.track_buffer(&shared);
        drop(shared);
        // Still held elsewhere: a fresh buffer, and the old one keeps waiting.
        let fresh = pool.take(16).0;
        assert_ne!(fresh.as_ptr(), ptr);
        drop(held);
        // Released: the same memory comes back.
        let again = pool.take(16).0;
        assert_eq!(again.as_ptr(), ptr);
        drop(fresh);
        drop(again);
        // A different size is never reused.
        let small = Arc::new(vec![0u8; 16]);
        pool.track_buffer(&small);
        assert_eq!(pool.take(32).0.len(), 32);
    }

    #[test]
    fn probe_args_bound_network_inputs_only() {
        let local = probe_args("clip.mp4");
        assert_eq!(local.join(" "), "-hide_banner -nostdin -i clip.mp4");
        assert!(!local.iter().any(|a| a == "-rw_timeout"));
        assert!(!local.iter().any(|a| a == "-timeout" || a == "-stimeout"));

        let http = probe_args("https://example.com/live/index.m3u8");
        assert_eq!(
            http.join(" "),
            "-hide_banner -nostdin -rw_timeout 5000000 -timeout 5000000 \
             -i https://example.com/live/index.m3u8"
        );

        let srt = probe_args("srt://example.com:9000?mode=caller");
        assert!(srt.windows(2).any(|w| w == ["-rw_timeout", "5000000"]));
        assert!(srt.windows(2).any(|w| w == ["-timeout", "5000000"]));

        let rtsp = probe_args("rtsp://example.com/live");
        assert!(rtsp.windows(2).any(|w| w == ["-rw_timeout", "5000000"]));
        assert!(rtsp.windows(2).any(|w| w == ["-stimeout", "5000000"]));

        // RTMP's own timeout unit differs, so it gets the generic I/O timeout only.
        let rtmp = probe_args("rtmp://example.com/live/stream");
        assert!(rtmp.windows(2).any(|w| w == ["-rw_timeout", "5000000"]));
        assert!(!rtmp.iter().any(|a| a == "-timeout" || a == "-stimeout"));

        // Only a URL scheme at the start is a network input.
        assert!(probe_timeout_args("C:/clips/http://a.mp4").is_empty());
    }

    #[test]
    fn concat_list_is_reused_and_removed_by_its_last_owner() {
        let dir =
            std::env::temp_dir().join(format!("ferrous-concat-reuse-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("reused clip.mp4");
        std::fs::write(&clip, b"x").unwrap();
        let input = clip.to_str().unwrap();
        let (list, text) = loop_list_target(input).unwrap();

        assert!(
            write_loop_list(&list, &text).unwrap(),
            "the first start writes the list"
        );
        assert!(
            !write_loop_list(&list, &text).unwrap(),
            "a matching list is reused instead of rewritten"
        );
        std::fs::write(&list, b"stale").unwrap();
        assert!(
            write_loop_list(&list, &text).unwrap(),
            "a stale list is replaced"
        );
        assert_eq!(std::fs::read(&list).unwrap(), text.as_bytes());
        assert_eq!(
            std::fs::read_to_string(&list).unwrap().lines().count(),
            1 + LOOP_REPEATS
        );

        std::fs::remove_file(&list).unwrap();
        let first = LoopListGuard::acquire(input).unwrap();
        let second = LoopListGuard::acquire(input).unwrap();
        assert!(list.exists());
        drop(first);
        assert!(list.exists(), "another live source still uses the list");
        drop(second);
        assert!(!list.exists(), "the last owner removes its concat file");
        let _ = std::fs::remove_dir_all(&dir);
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
        assert_eq!(parse_stream_info(text), (true, Some(30)));
        let silent = "  Stream #0:0: Video: h264, yuv420p, 1280x720, 120 fps, 120 tbr";
        assert_eq!(parse_stream_info(silent), (false, Some(120)));
        assert_eq!(
            parse_stream_info("  Stream #0:1: Audio: aac, 48000 Hz, stereo"),
            (true, None)
        );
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
