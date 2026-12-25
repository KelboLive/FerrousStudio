//! Live-ingest probe: streams the engine's test pattern to a real RTMP/RTMPS/SRT receiver.
//!
//! Nothing else in the repository ever pushes a stream to a receiver, so this is the evidence that
//! the container, the RTMP(S)/SRT handshake and the encoder path work against a real target. Start
//! the receiver first, then the probe:
//!
//! ```text
//! # terminal 1 (a local listener; prints the FLV to out.flv)
//! ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
//!
//! # terminal 2
//! cargo run --release -p ferrous-engine --example stream_probe -- --url rtmp://127.0.0.1:1935/live/test
//! ```
//!
//! See `docs/archive/wip/perf/STREAM-PROBE.md` for what PASS looks like, how to point it at a real service
//! key, and what a loopback listener does not prove.
//!
//! The probe builds an isolated engine (no user settings are read or written), puts a test pattern
//! in the active scene, splits `--url` into the server and key the way `ferrous_output::stream_url`
//! joins them, starts the stream through the shipping API, lets it run for `--seconds`, stops it and
//! waits for the stop completion. The summary line is key=value so a script can read it; `--out-json`
//! writes the same numbers as JSON and leaves no other file behind (the settings folder is a private
//! temp directory, printed at start-up).
//!
//! What the numbers mean:
//!
//! * `started`: [`Engine::start_streaming`] accepted the settings and an output is attached (or
//!   reconnecting). It does not by itself prove the receiver accepted the connection.
//! * `first_frame_ms`: from the start request until the first frame was handed to the output (written
//!   to FFmpeg's encoder input, or submitted to the in-process NVENC drain). It includes the GPU
//!   encoder attach wait (up to 3 s) and the RTMP handshake, but *not* a receiver's acknowledgement:
//!   TCP/FLV buffering means a frame can be counted here before the far end has muxed it.
//! * `frames`/`bytes`: cumulative across a reconnect (a retried output restarts its counters) so a
//!   run that dropped and recovered still reports what it sent. `bytes` is the engine's
//!   `OutputStatus::bytes_written` — bytes handed to the output, which for an FFmpeg-encoded stream
//!   is the raw frames written to FFmpeg's stdin, not the wire size; the wire rate is `kbps`, the
//!   peak bitrate FFmpeg reported in its progress output. `reconnects` is how many times the output
//!   was replaced.
//! * `seconds_streamed`: the wall time from the start returning to the stop request (the window the
//!   event loop ran), not the sum of live connections and not including the start's attach wait.
//! * `stop_result`: `ok`, `error`, `no-completion` (the finaliser never answered within 30 s), or
//!   `not-started` (nothing was attached); a failed stop's text is on the `stop_error` line.
//!
//! Exit codes: 0 pass, 2 bad arguments, 3 the stream never started, 4 no frame was handed to it,
//! 5 the stop failed or did not complete, 6 the JSON result could not be written, 7 the engine never
//! rendered a frame, 8 frames were written but FFmpeg never reported muxing (the receiver did not
//! accept the stream).
#![allow(clippy::field_reassign_with_default)] // settings are built from a default and a few fields

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ferrous_core::{EncoderSettings, SceneCollection, Settings, SourceConfig, VideoSettings};
use ferrous_engine::{Engine, EngineEvent, OutputStatus};

const USAGE: &str = "\
usage: stream_probe --url <rtmp://|rtmps://|srt://...> [options]

  --url <url>            destination (required). The last path segment is the stream key,
                         as the services split it (`rtmp://host/app/KEY`).
  --seconds <n>          how long to stream (default 15)
  --encoder <name>       libx264 (default), h264_nvenc or hevc_nvenc
  --width <n>            canvas and encoder width (default 1280; even)
  --height <n>           canvas and encoder height (default 720; even)
  --fps <n>              frame rate (default 30)
  --config-dir <path>    isolated settings folder (default: a fresh directory in the temp folder)
  --out-json <path>      also write the measured result as JSON
  --no-audio             do not open the desktop/mic capture devices (the stream still carries one
                         silent AAC track: the engine always maps one audio track)
  -h, --help             this text";

/// How long to wait for the first frame before giving up on the receiver.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(20);
/// FFmpeg gets 15 s to flush on stop; leave room for that and the finaliser.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// The engine's render thread publishes status at its own cadence; 50 ms is well inside it.
const POLL: Duration = Duration::from_millis(50);

const ENCODERS: [&str; 3] = ["libx264", "h264_nvenc", "hevc_nvenc"];

struct Args {
    url: String,
    seconds: u64,
    encoder: String,
    width: u32,
    height: u32,
    fps: u32,
    config_dir: PathBuf,
    out_json: Option<PathBuf>,
    audio: bool,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut url: Option<String> = None;
        let mut seconds = 15u64;
        let mut encoder = "libx264".to_string();
        let mut width = 1280u32;
        let mut height = 720u32;
        let mut fps = 30u32;
        let mut config_dir =
            std::env::temp_dir().join(format!("ferrous-stream-probe-{}", std::process::id()));
        let mut out_json = None;
        let mut audio = true;

        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--url" => url = Some(value(&mut it, "--url")?),
                "--seconds" => seconds = number(&mut it, "--seconds")?,
                "--encoder" => encoder = value(&mut it, "--encoder")?,
                "--width" => width = number(&mut it, "--width")?,
                "--height" => height = number(&mut it, "--height")?,
                "--fps" => fps = number(&mut it, "--fps")?,
                "--config-dir" => config_dir = PathBuf::from(value(&mut it, "--config-dir")?),
                "--out-json" => out_json = Some(PathBuf::from(value(&mut it, "--out-json")?)),
                "--no-audio" => audio = false,
                "-h" | "--help" => {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument: {other}")),
            }
        }

        let url = url.ok_or_else(|| "--url is required".to_string())?;
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("rtmp://")
            || lower.starts_with("rtmps://")
            || lower.starts_with("srt://"))
        {
            return Err(format!(
                "--url must be an rtmp://, rtmps:// or srt:// URL, got {url}"
            ));
        }
        if seconds == 0 {
            return Err("--seconds must be at least 1".into());
        }
        if !ENCODERS.contains(&encoder.as_str()) {
            return Err(format!(
                "--encoder must be one of {}, got {encoder}",
                ENCODERS.join(", ")
            ));
        }
        if width < 16 || height < 16 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(format!(
                "--width/--height must be even and at least 16, got {width}x{height}"
            ));
        }
        if fps == 0 || fps > 240 {
            return Err(format!("--fps must be 1..=240, got {fps}"));
        }

        Ok(Self {
            url,
            seconds,
            encoder,
            width,
            height,
            fps,
            config_dir,
            out_json,
            audio,
        })
    }
}

fn value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn number<T: std::str::FromStr>(
    it: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<T, String> {
    let raw = value(it, flag)?;
    raw.parse()
        .map_err(|_| format!("{flag}: not a number: {raw}"))
}

/// Splits a destination into the server and key that `ferrous_output::stream_url` joins back into
/// the same URL: the last path segment for RTMP(S), `streamid=` for SRT (the other query parameters
/// stay on the server). Passing the whole URL as `server` with an empty key would also work, but
/// splitting it the way the services do keeps this probe on the same path a real key takes.
fn split_destination(url: &str) -> (String, String) {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("srt://") {
        let Some(q) = url.find('?') else {
            return (url.to_string(), String::new());
        };
        // `query` is everything after the `?`; `base` keeps it so the join can append `?`/`&`.
        let (base, query) = url.split_at(q + 1);
        let mut key = String::new();
        let mut kept = Vec::new();
        for part in query.split('&') {
            match part.strip_prefix("streamid=") {
                Some(v) => key = v.to_string(),
                None if !part.is_empty() => kept.push(part),
                None => {}
            }
        }
        if key.is_empty() {
            return (url.to_string(), String::new());
        }
        return if kept.is_empty() {
            (base.trim_end_matches('?').to_string(), key)
        } else {
            (format!("{base}{}", kept.join("&")), key)
        };
    }
    let host_start = url.find("://").map_or(0, |i| i + 3);
    match url.rfind('/') {
        Some(i) if i > host_start => (url[..i].to_string(), url[i + 1..].to_string()),
        _ => (url.to_string(), String::new()),
    }
}

/// Cumulative output counters across reconnects: a retried stream is a new output whose counters
/// restart, so a drop is visible as the counters going backwards.
#[derive(Default)]
struct Tally {
    frames: u64,
    bytes: u64,
    last_frames: u64,
    last_bytes: u64,
    /// Output generations that produced frames (how many times the counters restarted).
    reconnects: u32,
    peak_kbps: f32,
}

impl Tally {
    fn observe(&mut self, st: &OutputStatus) {
        if st.frames_written < self.last_frames || st.bytes_written < self.last_bytes {
            self.frames += self.last_frames;
            self.bytes += self.last_bytes;
            self.last_frames = 0;
            self.last_bytes = 0;
            self.reconnects += 1;
        }
        self.last_frames = self.last_frames.max(st.frames_written);
        self.last_bytes = self.last_bytes.max(st.bytes_written);
        self.peak_kbps = self.peak_kbps.max(st.bitrate_kbps);
    }

    fn finish(&mut self) {
        self.frames += self.last_frames;
        self.bytes += self.last_bytes;
        self.last_frames = 0;
        self.last_bytes = 0;
    }
}

fn note(errors: &mut Vec<String>, message: impl Into<String>) {
    let message = message.into();
    let message = message.trim();
    if message.is_empty() || errors.iter().any(|e| e.as_str() == message) || errors.len() >= 12 {
        return;
    }
    errors.push(message.to_string());
}

fn main() -> ExitCode {
    let args = match Args::parse() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("stream_probe: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    ExitCode::from(run(args))
}

fn run(args: Args) -> u8 {
    // Everything the engine persists (plugin scan cache, a stray replay directory) lands here, never
    // in the user's profile. This is read lazily by `ferrous_core::paths::config_dir`, so it must be
    // set before the engine starts.
    if let Err(error) = std::fs::create_dir_all(&args.config_dir) {
        println!(
            "STREAM-PROBE: FAIL (could not create the config dir {}: {error})",
            args.config_dir.display()
        );
        return 2;
    }
    std::env::set_var("FERROUS_CONFIG_DIR", &args.config_dir);
    println!(
        "STREAM-PROBE: config_dir={} (no user settings are read or written)",
        args.config_dir.display()
    );

    // The destination exactly as the engine builds it: `Target::Stream` gets
    // `ferrous_output::stream_url(server, key)`, so the split above must round-trip.
    let (server, key) = split_destination(&args.url);
    let masked = ferrous_output::stream_url(&server, "****");
    println!(
        "STREAM-PROBE: destination={masked} (encoder={}, {}x{}@{}, {} s)",
        args.encoder, args.width, args.height, args.fps, args.seconds
    );

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: args.width,
        base_height: args.height,
        output_width: args.width,
        output_height: args.height,
        fps: args.fps,
        ..VideoSettings::default()
    };
    settings.stream.service = "Custom".into();
    settings.stream.server = server;
    settings.stream.key = key;
    settings.stream.encoder = EncoderSettings {
        encoder: args.encoder.clone(),
        // Empty = the catalog's preset for this encoder (`p5` for NVENC, `veryfast` for x264);
        // `streaming_default`'s x264 preset is not valid for NVENC.
        preset: String::new(),
        ..EncoderSettings::streaming_default()
    };
    // A guarded default: nothing in this run records, but a stray post-process must not land in the
    // user's Videos folder either.
    settings.record.folder = args.config_dir.join("recordings");
    if !args.audio {
        settings.audio.desktop_enabled = false;
        settings.audio.mic_enabled = false;
        settings.audio.desktop_monitor = 0;
        settings.audio.mic_monitor = 0;
        settings.audio.extra_inputs.clear();
    }

    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: args.width,
            height: args.height,
        },
    );

    let engine = Engine::start(settings, scenes);
    let warm = Instant::now();
    while engine.status().pipeline_frames == 0 {
        if warm.elapsed() > Duration::from_secs(15) {
            println!("STREAM-PROBE: FAIL (the engine never rendered a frame)");
            return 7;
        }
        std::thread::sleep(POLL);
    }
    // Let the compositor, audio engine and encoder path settle so the first-frame number measures
    // the stream, not engine start-up.
    std::thread::sleep(Duration::from_millis(500));

    let mut errors = Vec::new();
    let mut first_frame_ms: Option<u64> = None;
    let mut tally = Tally::default();
    let start_requested = Instant::now();
    let start = engine.start_streaming();
    // The streaming window starts once the start returns; `first_frame_ms` keeps the request as its
    // zero so the encoder-attach wait (up to 3 s) is part of what it measures.
    let window = Instant::now();
    let started = start.is_ok() && engine.is_streaming();
    match &start {
        Ok(()) => {
            println!("STREAM-PROBE: a stream output is attached; waiting for the first frame")
        }
        Err(error) => {
            note(&mut errors, format!("{error:#}"));
            println!("STREAM-PROBE: start refused: {error:#}");
        }
    }

    if started {
        let duration = Duration::from_secs(args.seconds);
        while window.elapsed() < duration {
            let st = engine.status().streaming;
            tally.observe(&st);
            for event in engine.drain_events() {
                if let EngineEvent::Error(message) = event {
                    note(&mut errors, message);
                }
            }
            if first_frame_ms.is_none() && tally.last_frames > 0 {
                let ms = start_requested.elapsed().as_millis() as u64;
                first_frame_ms = Some(ms);
                println!("STREAM-PROBE: first frame handed to the output after {ms} ms");
            }
            if first_frame_ms.is_none() && start_requested.elapsed() > FIRST_FRAME_TIMEOUT {
                note(
                    &mut errors,
                    format!(
                        "no frame was handed to the output within {} s",
                        FIRST_FRAME_TIMEOUT.as_secs()
                    ),
                );
                break;
            }
            // The engine gave up reconnecting; the error event says why.
            if !engine.is_streaming() {
                note(
                    &mut errors,
                    "the engine stopped the stream before the end of the run",
                );
                break;
            }
            std::thread::sleep(POLL);
        }
        // One edge-of-run sample after the last tick.
        tally.observe(&engine.status().streaming);
        if first_frame_ms.is_none() && tally.last_frames > 0 {
            first_frame_ms = Some(start_requested.elapsed().as_millis() as u64);
        }
    }
    let seconds_streamed = window.elapsed().as_secs_f64();
    tally.finish();

    let waited = engine.stop_streaming().recv_timeout(STOP_TIMEOUT);
    let (stop_result, stop_detail) = match (started, waited) {
        // A start that never attached has nothing to finalise; `stop_streaming` returns at once.
        (false, _) => ("not-started", None),
        (true, Ok(Ok(()))) => ("ok", None),
        (true, Ok(Err(error))) => ("error", Some(format!("{error:#}"))),
        (true, Err(error)) => ("no-completion", Some(error.to_string())),
    };
    // The finaliser drains FFmpeg; the events it sent are worth one last look.
    std::thread::sleep(Duration::from_millis(150));
    for event in engine.drain_events() {
        if let EngineEvent::Error(message) = event {
            note(&mut errors, message);
        }
    }

    let first_frame = first_frame_ms.map_or(-1i64, |ms| ms as i64);
    let kbps = tally.peak_kbps;
    let error_text = errors.join(" | ");

    println!(
        "STREAM-PROBE: started={started} first_frame_ms={first_frame} seconds_streamed={seconds_streamed:.3} frames={} bytes={} kbps={kbps:.1} stop_result={stop_result} reconnects={}",
        tally.frames, tally.bytes, tally.reconnects
    );
    if !error_text.is_empty() {
        println!("STREAM-PROBE: error={error_text}");
    }
    if let Some(detail) = &stop_detail {
        println!("STREAM-PROBE: stop_error={detail}");
    }
    if tally.frames > 0 && kbps <= 0.0 {
        println!(
            "STREAM-PROBE: note: frames were written but FFmpeg reported no bitrate; the far end may not have accepted the connection"
        );
    }

    let mut code = 0u8;
    let mut reason = String::new();
    if !started {
        code = 3;
        reason = "the stream never started".into();
    } else if tally.frames == 0 {
        code = 4;
        reason = "no frame was handed to the stream".into();
    } else if stop_result != "ok" {
        code = 5;
        reason = match &stop_detail {
            Some(detail) => format!("the stop did not complete ({detail})"),
            None => format!("the stop did not complete ({stop_result})"),
        };
    } else if kbps <= 0.0 && seconds_streamed >= 3.0 {
        // FFmpeg's progress line is computed from muxed output: no bitrate means it never got as far
        // as writing packets to the receiver, so the frames above never left the process.
        code = 8;
        reason =
            "frames were written but FFmpeg never reported muxing (the receiver did not accept the stream)"
                .into();
    }

    if let Some(path) = &args.out_json {
        let result = serde_json::json!({
            "started": started,
            "first_frame_ms": first_frame_ms,
            "requested_seconds": args.seconds,
            "seconds_streamed": seconds_streamed,
            "frames": tally.frames,
            "bytes": tally.bytes,
            "kbps": kbps,
            "stop_result": stop_result,
            "stop_detail": stop_detail,
            "error": error_text,
            "errors": errors,
            "reconnects": tally.reconnects,
            "encoder": args.encoder,
            "width": args.width,
            "height": args.height,
            "fps": args.fps,
            "audio_capture": args.audio,
            "destination": masked,
            "config_dir": args.config_dir.display().to_string(),
            "exit_code": code,
        });
        let written = serde_json::to_vec_pretty(&result)
            .map_err(|error| error.to_string())
            .and_then(|json| std::fs::write(path, json).map_err(|error| error.to_string()));
        if let Err(error) = written {
            println!(
                "STREAM-PROBE: FAIL (could not write {}: {error})",
                path.display()
            );
            code = 6;
            reason = format!("the JSON result could not be written to {}", path.display());
        }
    }

    if code == 0 {
        println!(
            "STREAM-PROBE: PASS ({:.1} s, {} frames, {} bytes, {kbps:.1} kbps, first frame {first_frame} ms)",
            seconds_streamed, tally.frames, tally.bytes
        );
    } else {
        println!("STREAM-PROBE: FAIL ({reason})");
    }
    println!(
        "STREAM-PROBE: local listener: ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv"
    );
    println!(
        "STREAM-PROBE: then:           cargo run --release -p ferrous-engine --example stream_probe -- --url rtmp://127.0.0.1:1935/live/test"
    );

    // `engine` drops here, after the stop completion: no output is torn down by process exit.
    code
}
