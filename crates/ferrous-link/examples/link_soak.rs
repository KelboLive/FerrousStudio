//! Ferrous Link loopback soak: a real [`LinkSender`] and a real [`LinkReceiver`] on one machine.
//!
//! This is the harness `docs/wip/link-protocol/AUDIT.md` and
//! `docs/wip/link-reliability/AUDIT.md` ask for: the normal send path (JPEG workers / lossless /
//! FFmpeg), the normal receive path (socket thread, decode workers, presenter, `Timeline`), no mock
//! and no direct access to private state. Two roles, run as two processes by
//! `tools/soak-link.ps1`:
//!
//! ```text
//! link_soak --role sender   --port 47900 --state sender.jsonl --codec jpeg85 [--seconds N]
//! link_soak --role receiver --target 127.0.0.1:47900 --state receiver.jsonl --seconds N
//! ```
//!
//! Each role appends one JSON object per line, once a second, plus one line on every connection
//! transition and phase change (`event` = `listening`, `connected`, `disconnected`, `phase`,
//! `summary`). The orchestrator reads those lines and enforces the pass criteria; it never parses
//! stdout.
//!
//! ## What the sender sends
//!
//! 1080p60 (configurable) BGRA, 5 s static then 5 s animated, repeating, plus 20 ms chunks of a
//! 440 Hz stereo tone. The static phase reproduces the engine's own behaviour rather than a
//! convenient one: the engine hands the Link the *same* `Arc` while the canvas is static and forces
//! one real redraw per second (`engine/lib.rs`, the 1 s `force_next_draw`/`force_link_keyframes`
//! tick), so this harness pushes the same `Arc` every tick and one fresh copy of the same pixels a
//! second. That is what makes "static costs ~1 encode/s" a measurement instead of a tautology: the
//! JPEG/Lossless dispatcher turns the unchanged ticks into `REPEAT` and encodes only the refresh;
//! the FFmpeg Hardware path feeds only the refresh and counts the rest in `frames_static_skipped`.
//!
//! ## What can and cannot be measured here
//!
//! * **Enforced by `tools/soak-link.ps1`**: connect, disconnect-clears, reconnect, stale-frame
//!   returns, static/animated encode rate, picture latency, receiver memory, unexpected disconnects.
//! * **Not measurable from the public API**: the true A/V offset. The receiver's audio sink is
//!   handed PCM with no timestamp and no presentation instant (`receiver::AudioSink`), and the video
//!   side's sender→local mapping is private. This example reports the pacer's hold
//!   (`last_frame_due_us - last_frame_received_us`) as an explicitly labelled **proxy** of the video
//!   half of the skew, in milliseconds; the orchestrator prints the A/V criterion as `unmeasured`
//!   and never passes it on the proxy. `docs/wip/link-soak/REPORT.md` says what a real measurement
//!   would need.
//! * **Send-queue depth** comes from `SenderStats`' 1 Hz sample of the per-client queues
//!   (`queue_bytes`, its per-client max, the video-deque depth and the budget-cut count). The
//!   receiver's per-picture hand-off latency (`handoff_ms_*`, `handoff_samples`) is the other new
//!   series: it is sampled per picture, unlike the 1 Hz `latency_ms` snapshot of the pacer's
//!   scheduled time.
//! * **C4** (stale JPEG encode jobs) is measured by running the sender faster than the encoder can
//!   keep up and watching `frames_skipped` rise while the picture latency stays bounded.
//! * **C5** (an un-drawn Link source) needs a consumer that stops polling. The receiver's
//!   `--pause-poll-at <sec> --pause-poll-for <sec>` does that: for that window nothing calls
//!   `latest_frame`, so the timeline's idle path releases the ring and the decoder skips JPEG
//!   pictures. The state lines carry `frames_idle_skipped` and `audio_chunks_dropped` (C9), plus
//!   `poll_paused`/`poll_resumed` events, so the transition and the resume picture are evidence.
//!   The soak script does not pass these flags, so its behaviour is unchanged.
//!
//! * **C10** (reconnect policy and the honest session state) is visible in the state lines as
//!   `state` (`connecting`/`live`/`recovering`/`stalled`/`reconnecting`/`stopped`), `attempts` and
//!   `retry_in_ms`; `stalled` (and `connected: false`) arrives 1.5 s into a silence, long before the
//!   3 s session deadline. A `connected`/`disconnected` event follows the flag, so the
//!   orchestrator's "disconnect clears" check sees the stall too.
//! * **L16** (a stalled picture orderer) is `orderer_stalls` + `orderer_stall_ms` on both roles: a
//!   non-zero count means a worker died and the picture skipped ahead instead of freezing.

// The state lines are one big `serde_json::json!` object; adding keys (L1/L6/L7/L8) pushes the
// macro past the default expansion limit.
#![recursion_limit = "256"]

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::receiver::AudioSink;
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};
use serde_json::{json, Value};

/// One JSON object per line, flushed line by line so the orchestrator can tail the file while the
/// process runs (and so a forced kill cannot lose the last completed second).
struct StateLog {
    file: File,
}

impl StateLog {
    fn create(path: &std::path::Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(Self {
            file: File::create(path)?,
        })
    }

    fn line(&mut self, value: Value) {
        // A failed state write must not kill the soak: the run is still useful without that line,
        // and the orchestrator reports a short series as a setup failure.
        let _ = writeln!(self.file, "{value}");
        let _ = self.file.flush();
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Opts {
    role: String,
    port: u16,
    target: String,
    seconds: f64,
    state: PathBuf,
    codec: LinkCodec,
    codec_name: String,
    width: u32,
    height: u32,
    fps: u32,
    pin: String,
    display_fps: u32,
    static_secs: f64,
    animated_secs: f64,
    /// C5: stop polling for pictures at this many seconds (0 = never), for `pause_poll_for`
    /// seconds. The soak script never sets it; it simulates a Link source that is configured but
    /// not drawn, so the idle ring release and decode skip can be measured on one machine.
    pause_poll_at: f64,
    pause_poll_for: f64,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            role: String::new(),
            port: 0,
            target: String::new(),
            // 0 = run until killed (the orchestrator kills the sender and the receiver ends first).
            seconds: 0.0,
            state: PathBuf::from("link-soak.jsonl"),
            codec: LinkCodec::Jpeg {
                quality: 85,
                full_chroma: false,
            },
            codec_name: "jpeg85".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            pin: String::new(),
            display_fps: 60,
            static_secs: 5.0,
            animated_secs: 5.0,
            pause_poll_at: 0.0,
            pause_poll_for: 10.0,
        }
    }
}

fn parse_codec(name: &str) -> anyhow::Result<LinkCodec> {
    Ok(match name {
        "jpeg85" => LinkCodec::Jpeg {
            quality: 85,
            full_chroma: false,
        },
        "jpeg95" => LinkCodec::Jpeg {
            quality: 95,
            full_chroma: false,
        },
        "jpeg85-444" => LinkCodec::Jpeg {
            quality: 85,
            full_chroma: true,
        },
        "lossless" => LinkCodec::Lossless,
        other => {
            let (kind, kbps) = other.split_once(':').ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown codec {other}: use jpeg85, jpeg95, jpeg85-444, lossless, \
                     x264:<kbps>, nvenc:<kbps>, hevc:<kbps> or av1:<kbps>"
                )
            })?;
            let encoder = match kind {
                "x264" => "libx264",
                "nvenc" => "h264_nvenc",
                "hevc" => "hevc_nvenc",
                "av1" => "av1_nvenc",
                other => {
                    anyhow::bail!("unknown hardware codec {other}: use x264, nvenc, hevc or av1")
                }
            };
            LinkCodec::Hardware {
                encoder: encoder.to_string(),
                bitrate_kbps: kbps.parse().map_err(|_| {
                    anyhow::anyhow!("bad bitrate {kbps}: expected kbps as a number")
                })?,
                // The engine's default Link preset.
                preset: 6,
            }
        }
    })
}

impl Opts {
    fn parse(args: &[String]) -> anyhow::Result<Self> {
        let mut o = Opts::default();
        let mut codec_name: Option<String> = None;
        let mut i = 0;
        while i < args.len() {
            let key = args[i].as_str();
            let needs = |idx: usize| -> anyhow::Result<String> {
                args.get(idx)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("{key} needs a value"))
            };
            match key {
                "--role" => {
                    o.role = needs(i + 1)?;
                    i += 2;
                }
                "--port" => {
                    o.port = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--port must be 0-65535"))?;
                    i += 2;
                }
                "--target" => {
                    o.target = needs(i + 1)?;
                    i += 2;
                }
                "--seconds" => {
                    o.seconds = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--seconds must be a number"))?;
                    i += 2;
                }
                "--state" => {
                    o.state = PathBuf::from(needs(i + 1)?);
                    i += 2;
                }
                "--codec" => {
                    codec_name = Some(needs(i + 1)?);
                    i += 2;
                }
                "--width" => {
                    o.width = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--width must be a number"))?;
                    i += 2;
                }
                "--height" => {
                    o.height = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--height must be a number"))?;
                    i += 2;
                }
                "--fps" => {
                    o.fps = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--fps must be a number"))?;
                    i += 2;
                }
                "--pin" => {
                    o.pin = needs(i + 1)?;
                    i += 2;
                }
                "--display-fps" => {
                    o.display_fps = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--display-fps must be a number"))?;
                    i += 2;
                }
                "--static-secs" => {
                    o.static_secs = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--static-secs must be a number"))?;
                    i += 2;
                }
                "--animated-secs" => {
                    o.animated_secs = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--animated-secs must be a number"))?;
                    i += 2;
                }
                "--pause-poll-at" => {
                    o.pause_poll_at = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--pause-poll-at must be a number"))?;
                    i += 2;
                }
                "--pause-poll-for" => {
                    o.pause_poll_for = needs(i + 1)?
                        .parse()
                        .map_err(|_| anyhow::anyhow!("--pause-poll-for must be a number"))?;
                    i += 2;
                }
                other => anyhow::bail!("unknown argument {other}"),
            }
        }
        anyhow::ensure!(
            o.role == "sender" || o.role == "receiver",
            "--role sender|receiver is required"
        );
        if let Some(name) = codec_name {
            o.codec = parse_codec(&name)?;
            o.codec_name = name;
        }
        anyhow::ensure!(o.width >= 16 && o.height >= 16, "frame size is too small");
        anyhow::ensure!(o.fps >= 1, "--fps must be at least 1");
        Ok(o)
    }
}

// ---------------------------------------------------------------------------
// Frames and audio.
// ---------------------------------------------------------------------------

/// Deterministic fine texture, so JPEG has to work for its size (a flat colour compresses to
/// nothing and would make the bandwidth numbers meaningless). Same construction as `link_bench`.
fn noise(w: u32, h: u32) -> Vec<u8> {
    let mut seed = 0x1234_5678u32;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    (0..(w as usize * h as usize))
        .map(|_| (rnd() & 0x3f) as u8)
        .collect()
}

/// One BGRA picture: sky/ground gradient, texture, and a bright box whose position is `shift`.
fn picture(w: u32, h: u32, tex: &[u8], shift: usize) -> VideoFrame {
    let (wu, hu) = (w as usize, h as usize);
    let mut d = vec![0u8; wu * hu * 4];
    for y in 0..hu {
        for x in 0..wu {
            let i = (y * wu + x) * 4;
            let t = tex[(y * wu + (x + shift) % wu) % tex.len()];
            let bx = (x + shift * 3) % wu;
            let in_box = bx > wu / 3 && bx < (wu * 2) / 3 && y > hu / 3 && y < hu / 2;
            d[i] = ((x * 255 / wu) as u8 / 2).saturating_add(t);
            d[i + 1] = ((y * 255 / hu) as u8 / 2).saturating_add(t);
            d[i + 2] = if in_box { 240 } else { 60u8.saturating_add(t) };
            d[i + 3] = 255;
        }
    }
    VideoFrame::new(w, h, d)
}

fn animated_frames(w: u32, h: u32, count: usize) -> Vec<VideoFrame> {
    let tex = noise(w, h);
    (0..count).map(|k| picture(w, h, &tex, k * 7)).collect()
}

/// The still picture. Every static tick pushes this exact `Arc`; once a second the sender pushes a
/// fresh copy of the same pixels, which is the engine's forced redraw.
fn static_frame(w: u32, h: u32) -> VideoFrame {
    let tex = noise(w, h);
    picture(w, h, &tex, 0)
}

/// 440 Hz stereo, 48 kHz, at -14 dBFS: loud enough that the PCM path is real work, quiet enough not
/// to clip after the Link's f32 -> i16 conversion.
struct Tone {
    phase: f64,
}

impl Tone {
    fn new() -> Self {
        Self { phase: 0.0 }
    }

    /// `frames` stereo frames (2 × frames interleaved f32 samples).
    fn chunk(&mut self, frames: usize) -> Vec<f32> {
        let step = std::f64::consts::TAU * 440.0 / 48_000.0;
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            let s = (self.phase.sin() * 0.2) as f32;
            self.phase += step;
            if self.phase >= std::f64::consts::TAU {
                self.phase -= std::f64::consts::TAU;
            }
            out.push(s);
            out.push(s);
        }
        out
    }
}

/// Mean of a coarse grid of the picture. Proves a decoded picture is real (not an all-zero or
/// all-255 buffer) without depending on the codec's exact pixels.
fn probe_picture(f: &VideoFrame) -> [u32; 4] {
    let (wu, hu) = (f.width as usize, f.height as usize);
    let mut sum = [0u64; 4];
    let mut n = 0u64;
    if wu >= 8 && hu >= 8 {
        for gy in 0..8usize {
            for gx in 0..8usize {
                let x = (wu - 1) * gx / 7;
                let y = (hu - 1) * gy / 7;
                let i = (y * wu + x) * 4;
                if i + 3 < f.data.len() {
                    for c in 0..4 {
                        sum[c] += f.data[i + c] as u64;
                    }
                    n += 1;
                }
            }
        }
    }
    if n == 0 {
        return [0; 4];
    }
    [
        (sum[0] / n) as u32,
        (sum[1] / n) as u32,
        (sum[2] / n) as u32,
        (sum[3] / n) as u32,
    ]
}

fn percentile(sorted: &[u32], p: f64) -> Option<u32> {
    if sorted.is_empty() {
        return None;
    }
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    Some(sorted[idx.min(sorted.len() - 1)])
}

fn p50_p95(values: &[u32]) -> (Option<u32>, Option<u32>) {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    (percentile(&sorted, 0.50), percentile(&sorted, 0.95))
}

// ---------------------------------------------------------------------------
// Sender.
// ---------------------------------------------------------------------------

fn run_sender(o: &Opts) -> anyhow::Result<()> {
    let w = o.width & !1;
    let h = o.height & !1;
    let fps = o.fps.max(1);
    let ffmpeg = ferrous_encode::ffmpeg::locate("");
    let cfg = SenderConfig {
        name: "link-soak".into(),
        codec: o.codec.clone(),
        width: w,
        height: h,
        fps,
        port: o.port,
        pin: o.pin.clone(),
        audio: true,
        ffmpeg,
        external_stream: false,
    };
    // The orchestrator restarts this process on the *same* port right after killing the previous
    // one. The library's port-reuse grace is per process, so a cross-process restart can briefly
    // meet a socket still in teardown: retry rather than fail the whole soak.
    let deadline = Instant::now() + Duration::from_secs(10);
    let sender = loop {
        match LinkSender::start(cfg.clone()) {
            Ok(s) => break s,
            Err(e) if Instant::now() < deadline => {
                eprintln!("link_soak sender: cannot listen yet ({e}); retrying");
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => return Err(e),
        }
    };
    let mut log = StateLog::create(&o.state)?;
    let t0 = Instant::now();
    log.line(json!({
        "role": "sender",
        "event": "listening",
        "wall_ms": wall_ms(),
        "port": sender.port,
        "codec": o.codec_name,
        "width": w,
        "height": h,
        "fps": fps,
    }));

    let static_base = static_frame(w, h);
    let animated = animated_frames(w, h, 8);
    let frame_period = Duration::from_secs_f64(1.0 / fps as f64);
    let cycle = o.static_secs + o.animated_secs;
    let mut tone = Tone::new();
    let mut next_frame = Instant::now();
    let mut next_audio = Instant::now();
    let mut next_state = Instant::now() + Duration::from_secs(1);
    let mut last_static_refresh = Instant::now() - Duration::from_secs(2);
    let mut pushes = 0u64;
    let mut audio_pushes = 0u64;
    let mut static_refresh_pushes = 0u64;
    let mut last_phase = true;

    loop {
        let now = Instant::now();
        if o.seconds > 0.0 && now.duration_since(t0).as_secs_f64() >= o.seconds {
            break;
        }
        let t = now.duration_since(t0).as_secs_f64();
        let in_cycle = if cycle > 0.0 { t % cycle } else { 0.0 };
        let static_phase = cycle > 0.0 && in_cycle < o.static_secs;
        let cycle_index = if cycle > 0.0 { (t / cycle) as u64 } else { 0 };

        if static_phase {
            // The engine's static tick: same `Arc` every frame, one real redraw a second.
            if now.duration_since(last_static_refresh) >= Duration::from_secs(1) {
                let fresh = VideoFrame::new(w, h, (*static_base.data).clone());
                sender.push_frame(&fresh);
                last_static_refresh = now;
                static_refresh_pushes += 1;
            } else {
                sender.push_frame(&static_base);
            }
        } else if !animated.is_empty() {
            sender.push_frame(&animated[pushes as usize % animated.len()]);
        }
        pushes += 1;

        // 20 ms audio chunks, kept on their own cadence so a slow frame tick cannot starve audio.
        while now >= next_audio {
            let chunk = tone.chunk(960);
            sender.push_audio(&chunk);
            audio_pushes += 1;
            next_audio += Duration::from_millis(20);
        }

        if static_phase != last_phase {
            last_phase = static_phase;
            log.line(sender_line(
                o,
                &sender,
                t,
                static_phase,
                cycle_index,
                pushes,
                audio_pushes,
                static_refresh_pushes,
                "phase",
            ));
        }
        if now >= next_state {
            next_state += Duration::from_secs(1);
            log.line(sender_line(
                o,
                &sender,
                t,
                static_phase,
                cycle_index,
                pushes,
                audio_pushes,
                static_refresh_pushes,
                "tick",
            ));
        }

        next_frame += frame_period;
        match next_frame.checked_duration_since(Instant::now()) {
            Some(d) => std::thread::sleep(d),
            // Fell behind (a stall, a suspended process): re-anchor instead of bursting.
            None => next_frame = Instant::now(),
        }
    }

    log.line(sender_line(
        o,
        &sender,
        t0.elapsed().as_secs_f64(),
        last_phase,
        0,
        pushes,
        audio_pushes,
        static_refresh_pushes,
        "summary",
    ));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sender_line(
    o: &Opts,
    sender: &LinkSender,
    t: f64,
    static_phase: bool,
    cycle_index: u64,
    pushes: u64,
    audio_pushes: u64,
    static_refresh_pushes: u64,
    event: &str,
) -> Value {
    let s = &sender.stats;
    let event = if event == "tick" {
        Value::Null
    } else {
        json!(event)
    };
    let phase = if static_phase { "static" } else { "animated" };
    json!({
        "role": "sender",
        "event": event,
        "wall_ms": wall_ms(),
        "t_ms": (t * 1000.0) as u64,
        "phase": phase,
        "cycle": cycle_index,
        "listening": true,
        "port": sender.port,
        "codec": o.codec_name,
        "clients": s.clients.load(Ordering::Relaxed),
        "frames_sent": s.frames_sent.load(Ordering::Relaxed),
        "frames_dropped": s.frames_dropped.load(Ordering::Relaxed),
        "frames_skipped": s.frames_skipped.load(Ordering::Relaxed),
        "frames_static_skipped": s.frames_static_skipped.load(Ordering::Relaxed),
        // L3: which encode path each picture took. gpu-yuv > 0 proves the zero-copy YCbCr path is
        // active; bgra > 0 is the fallback (scaled / 4:4:4 / no GPU YCbCr).
        "frames_from_gpu_yuv": s.frames_from_gpu_yuv.load(Ordering::Relaxed),
        "frames_from_bgra": s.frames_from_bgra.load(Ordering::Relaxed),
        // L16: encode-orderer stalls (a worker died; the picture skipped instead of freezing).
        "orderer_stalls": s.orderer_stalls.load(Ordering::Relaxed),
        "bytes_sent": s.bytes_sent.load(Ordering::Relaxed),
        "kbps": s.kbps.load(Ordering::Relaxed),
        "quality": s.quality.load(Ordering::Relaxed),
        // C2: 1 Hz sample of the per-client send queues. Bytes for the ordered queue (audio / the
        // Hardware stream), frames for the drop-newest video deques; `queue_bytes_max` is the
        // deepest single client, `queue_frames_max` the deepest sum; `queue_cuts` counts clients
        // disconnected for passing the queue budget.
        "queue_bytes": s.queue_bytes.load(Ordering::Relaxed),
        "queue_bytes_max": s.queue_bytes_max.load(Ordering::Relaxed),
        "queue_frames": s.queue_frames.load(Ordering::Relaxed),
        "queue_frames_max": s.queue_frames_max.load(Ordering::Relaxed),
        "queue_cuts": s.queue_cuts.load(Ordering::Relaxed),
        // L1: the kernel buffers this connection negotiated (bytes, capacity not occupancy). The
        // honest worst-case backlog is queue_bytes + these, not queue_bytes alone.
        "kernel_sndbuf_bytes": s.kernel_sndbuf_bytes.load(Ordering::Relaxed),
        "kernel_rcvbuf_bytes": s.kernel_rcvbuf_bytes.load(Ordering::Relaxed),
        "pushes": pushes,
        "audio_pushes": audio_pushes,
        "static_refresh_pushes": static_refresh_pushes,
    })
}

// ---------------------------------------------------------------------------
// Receiver.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Counters {
    polls: u64,
    new_pictures: u64,
    /// `latest_frame()` returned a picture while the link was down, past a 500 ms grace. The
    /// contract (receiver audit T1) is that the last picture must not outlive the connection.
    stale_frame_polls: u64,
    ever_connected: bool,
    /// Refreshed from the audio sink's counters before every state line.
    audio_chunks: u64,
    audio_samples: u64,
}

fn run_receiver(o: &Opts) -> anyhow::Result<()> {
    anyhow::ensure!(
        !o.target.is_empty(),
        "--target is required for the receiver"
    );
    let ffmpeg = ferrous_encode::ffmpeg::locate("");
    let chunks = Arc::new(AtomicU64::new(0));
    let samples = Arc::new(AtomicU64::new(0));
    let (c2, s2) = (chunks.clone(), samples.clone());
    let sink: AudioSink = Arc::new(move |pcm: &[f32]| {
        c2.fetch_add(1, Ordering::Relaxed);
        s2.fetch_add(pcm.len() as u64, Ordering::Relaxed);
    });
    let rx = LinkReceiver::start(&o.target, &o.pin, ffmpeg, Some(sink));
    let mut log = StateLog::create(&o.state)?;
    let t0 = Instant::now();
    let period = Duration::from_secs_f64(1.0 / o.display_fps.max(1) as f64);
    let mut next_tick = Instant::now();
    let mut next_state = Instant::now() + Duration::from_secs(1);
    let mut counters = Counters::default();
    let mut last: Option<Arc<Vec<u8>>> = None;
    let mut probe: Option<[u32; 4]> = None;
    let mut av: Vec<u32> = Vec::new();
    let mut disconnected_since: Option<Instant> = Some(Instant::now());
    let mut was_connected = false;
    // C5: a receiver that stops polling (an un-drawn source). The default (0) keeps polling every
    // tick, so the soak script's behaviour is unchanged.
    let mut poll_paused = false;

    let sample = |counters: &mut Counters| {
        counters.audio_chunks = chunks.load(Ordering::Relaxed);
        counters.audio_samples = samples.load(Ordering::Relaxed);
    };

    loop {
        let now = Instant::now();
        let elapsed_ms = now.duration_since(t0).as_millis() as u64;
        if o.seconds > 0.0 && elapsed_ms as f64 / 1000.0 >= o.seconds {
            break;
        }
        let elapsed = elapsed_ms as f64 / 1000.0;
        let should_pause = o.pause_poll_at > 0.0
            && elapsed >= o.pause_poll_at
            && elapsed < o.pause_poll_at + o.pause_poll_for;
        if should_pause != poll_paused {
            poll_paused = should_pause;
            sample(&mut counters);
            log.line(receiver_line(
                o,
                &rx,
                &counters,
                &av,
                probe,
                elapsed_ms,
                if poll_paused {
                    "poll_paused"
                } else {
                    "poll_resumed"
                },
            ));
        }
        // What the engine's render loop does: ask for the picture due now, every tick, whatever the
        // link state. Asking while disconnected is exactly the T1 assertion. While paused nothing
        // asks, which is the C5 idle state (the receiver must release the ring and stop decoding).
        let connected = rx.stats.connected.load(Ordering::Relaxed);
        // C10: `connected` also goes false while the transport is *stalled* (session still open). A
        // picture handed over then has not outlived the connection — only one handed over after the
        // session ended has. The stale gate therefore keys off the session state, not the flag.
        let session_over = matches!(
            rx.stats.session_state(),
            ferrous_link::LinkSession::Reconnecting | ferrous_link::LinkSession::Stopped
        );
        let frame = if poll_paused { None } else { rx.latest_frame() };
        if !poll_paused {
            counters.polls += 1;
        }
        if let Some(f) = &frame {
            if !last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &f.data)) {
                counters.new_pictures += 1;
                if probe.is_none() && !f.data.is_empty() {
                    probe = Some(probe_picture(f));
                }
                if last.is_some() {
                    // Pacer hold of a newly shown picture: the part of the receive delay that the
                    // audio delay line now mirrors. A proxy, never the A/V criterion itself. `due`
                    // and `recv` are microseconds on the receiver's timeline clock, so convert to
                    // the ms the field name and the report promise (the old code reported µs as ms).
                    let due = rx.stats.last_frame_due_us.load(Ordering::Relaxed);
                    let recv = rx.stats.last_frame_received_us.load(Ordering::Relaxed);
                    if due > recv {
                        av.push(((due - recv).min(1_000_000) / 1000) as u32);
                    }
                }
                last = Some(f.data.clone());
            }
        }

        if connected {
            if !was_connected {
                was_connected = true;
                counters.ever_connected = true;
                disconnected_since = None;
                sample(&mut counters);
                log.line(receiver_line(
                    o,
                    &rx,
                    &counters,
                    &av,
                    probe,
                    elapsed_ms,
                    "connected",
                ));
            }
        } else {
            if was_connected {
                was_connected = false;
                disconnected_since = Some(now);
                sample(&mut counters);
                log.line(receiver_line(
                    o,
                    &rx,
                    &counters,
                    &av,
                    probe,
                    elapsed_ms,
                    "disconnected",
                ));
            } else if disconnected_since.is_none() {
                disconnected_since = Some(now);
            }
            // 500 ms of grace: a picture queued just before the socket died is not stale yet. Only a
            // picture handed over after the *session* ended (not merely stalled) is stale (C10).
            if counters.ever_connected
                && session_over
                && disconnected_since
                    .is_some_and(|d| now.duration_since(d) > Duration::from_millis(500))
                && frame.is_some()
            {
                counters.stale_frame_polls += 1;
            }
        }

        if now >= next_state {
            next_state += Duration::from_secs(1);
            sample(&mut counters);
            log.line(receiver_line(
                o, &rx, &counters, &av, probe, elapsed_ms, "tick",
            ));
        }

        next_tick += period;
        match next_tick.checked_duration_since(Instant::now()) {
            Some(d) => std::thread::sleep(d),
            None => next_tick = Instant::now(),
        }
    }

    sample(&mut counters);
    let summary = receiver_line(
        o,
        &rx,
        &counters,
        &av,
        probe,
        t0.elapsed().as_millis() as u64,
        "summary",
    );
    println!("{summary}");
    log.line(summary);
    // Dropping `rx` here stops the reconnect loop and joins the socket thread.
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn receiver_line(
    o: &Opts,
    rx: &LinkReceiver,
    counters: &Counters,
    av: &[u32],
    probe: Option<[u32; 4]>,
    elapsed_ms: u64,
    event: &str,
) -> Value {
    let st = &rx.stats;
    let quality = serde_json::to_value(rx.quality()).unwrap_or(Value::Null);
    let (av50, av95) = p50_p95(av);
    // C3: per-picture hand-off latency (scheduled latency + the consumer's actual poll lateness).
    // p50/p95/max cover the newest 512 pictures; `handoff_samples` is the lifetime count, so the
    // last line says how many pictures the run sampled. The age series is the poll lateness alone
    // (µs on the timeline clock).
    let handoff = st.handoff_latency().unwrap_or_default();
    let handoff_age = st.handoff_age().unwrap_or_default();
    let event = if event == "tick" {
        Value::Null
    } else {
        json!(event)
    };
    json!({
        "role": "receiver",
        "event": event,
        "wall_ms": wall_ms(),
        "t_ms": elapsed_ms,
        "connected": st.connected.load(Ordering::Relaxed),
        // C10: the state a UI binds. `connected` stays for old consumers (false in every state but
        // live/recovering); `state` separates "dead transport" from "no picture yet".
        "state": st.session_state().as_str(),
        "attempts": st.attempt(),
        "retry_in_ms": st.retry_in_ms(),
        "awaiting_picture": st.awaiting_picture(),
        // L16: a decoder worker that died, skipped instead of frozen.
        "orderer_stalls": st.orderer_stalls.load(Ordering::Relaxed),
        "orderer_stall_ms": st.orderer_stall_ms.load(Ordering::Relaxed),
        "sender": st.sender_name.lock().clone(),
        "codec": st.codec.lock().clone(),
        "error": st.error.lock().clone(),
        "fps": st.fps.load(Ordering::Relaxed),
        "kbps": st.kbps.load(Ordering::Relaxed),
        "rtt_ms": st.rtt_ms.load(Ordering::Relaxed),
        "latency_ms": st.latency_ms.load(Ordering::Relaxed),
        "frames": st.frames.load(Ordering::Relaxed),
        "frames_received": st.frames_received.load(Ordering::Relaxed),
        "frames_decoded": st.frames_decoded.load(Ordering::Relaxed),
        "frames_displayed": st.frames_displayed.load(Ordering::Relaxed),
        "frames_dropped": st.frames_dropped.load(Ordering::Relaxed),
        "frames_late": st.frames_late.load(Ordering::Relaxed),
        // C5/C9 visibility: pictures skipped because nothing polled for a second, and audio chunks
        // the playout line discarded to stay inside its latency bound.
        "frames_idle_skipped": st.frames_idle_skipped.load(Ordering::Relaxed),
        "audio_chunks_dropped": st.audio_chunks_dropped.load(Ordering::Relaxed),
        // §14.14: the receive-side audio path, measured (buffer depth, underruns, jitter hold).
        "audio_chunks_received": st.audio_chunks_received.load(Ordering::Relaxed),
        "audio_chunks_played": st.audio_chunks_played.load(Ordering::Relaxed),
        "audio_late_chunks": st.audio_late_chunks.load(Ordering::Relaxed),
        "audio_underruns": st.audio_underruns.load(Ordering::Relaxed),
        "audio_silence_ms": st.audio_silence_ms.load(Ordering::Relaxed),
        "audio_buffer_ms": st.audio_buffer_ms.load(Ordering::Relaxed),
        "audio_hold_ms": st.audio_hold_ms.load(Ordering::Relaxed),
        "audio_jitter_ms": st.audio_jitter_ms.load(Ordering::Relaxed),
        "audio_late_play_ms": st.audio_late_play_ms.load(Ordering::Relaxed),
        "audio_drift_ppm": st.audio_drift_ppm.load(Ordering::Relaxed),
        // L6: samples removed with those chunks (the post-stall batch the mixer could not hold).
        "audio_samples_cut": st.audio_samples_cut.load(Ordering::Relaxed),
        "decode_errors": st.decode_errors.load(Ordering::Relaxed),
        // L7: pictures the decoders never saw because they were all busy (not a decode failure).
        "decode_backlog_drops": st.decode_backlog_drops.load(Ordering::Relaxed),
        // L8: the receiver's ring memory, so a soak can assert the bound instead of inferring it
        // from the process working set.
        "timeline_frames": st.timeline_frames.load(Ordering::Relaxed),
        "timeline_bytes": st.timeline_bytes.load(Ordering::Relaxed),
        // §14.12: the adaptive ring cap and why. `timeline_cap_reason` is the sentence a UI shows.
        "timeline_cap": st.timeline_cap.load(Ordering::Relaxed),
        "timeline_cap_p95_ms": st.timeline_cap_p95_us.load(Ordering::Relaxed) as f64 / 1000.0,
        "timeline_cap_reason": format!(
            "p95 {:.1} ms, display {:.1} ms -> {} frames",
            st.timeline_cap_p95_us.load(Ordering::Relaxed) as f64 / 1000.0,
            st.frame_period_us() as f64 / 1000.0,
            st.timeline_cap.load(Ordering::Relaxed),
        ),
        // L1: this side's kernel buffers at connect. Together with the sender's `kernel_sndbuf_bytes`
        // the soak can print the real worst-case backlog, not just the app queue.
        "socket_send_bytes": st.socket_send_bytes.load(Ordering::Relaxed),
        "socket_recv_bytes": st.socket_recv_bytes.load(Ordering::Relaxed),
        "frame_period_us": st.frame_period_us(),
        "quality": quality,
        "display_fps": o.display_fps,
        "polls": counters.polls,
        "new_pictures": counters.new_pictures,
        "stale_frame_polls": counters.stale_frame_polls,
        "audio_chunks": counters.audio_chunks,
        "audio_samples": counters.audio_samples,
        "av_proxy_ms_p50": av50,
        "av_proxy_ms_p95": av95,
        "handoff_ms_p50": handoff.p50_us as f64 / 1000.0,
        "handoff_ms_p95": handoff.p95_us as f64 / 1000.0,
        "handoff_ms_max": handoff.max_us as f64 / 1000.0,
        "handoff_samples": handoff.samples,
        "handoff_age_ms_p50": handoff_age.p50_us as f64 / 1000.0,
        "handoff_age_ms_p95": handoff_age.p95_us as f64 / 1000.0,
        "handoff_age_ms_max": handoff_age.max_us as f64 / 1000.0,
        "picture_probe": probe,
        "stats_line": st.stats_line(),
    })
}

fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = Opts::parse(&args)?;
    match opts.role.as_str() {
        "sender" => run_sender(&opts),
        _ => run_receiver(&opts),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("link_soak: {e:#}");
        std::process::exit(2);
    }
}
