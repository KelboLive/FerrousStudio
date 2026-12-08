//! Ferrous Link throughput benchmark over loopback.
//!
//! # Settling the product's JPEG quality default
//!
//! AUDIT-LINK-FULL Phase-0 item "S": every measured Link run in this repo was **q85** while the
//! product ships **q92**, so the default has never been measured. One command now runs the three
//! candidates at 1080p60 and prints, per row, what decides the question:
//!
//! ```text
//! cargo run -p ferrous-link --example link_bench -- --quality 92,85,75 --secs 30 --size 1920x1080 --fps 60
//! ```
//!
//! Run it again with the adaptive controller off to separate "q92 is too big" from "the
//! controller reacted":
//!
//! ```text
//! cargo run -p ferrous-link --example link_bench -- --quality 92,85,75 --adapt 0 --secs 30 --size 1920x1080 --fps 60
//! ```
//!
//! # Quality, not only size
//!
//! Each row also prints luma PSNR (dB), luma SSIM and Cb/Cr PSNR of the first picture the receiver
//! hands over, against the source frame that was pushed. SSIM uses 8×8 non-overlapping blocks with
//! a box window (C1 = 6.5025, C2 = 58.5225). Chroma is reported separately as BT.601 full-range
//! Cb/Cr PSNR because **luma cannot see what 4:4:4 buys**. `--content both` runs a photographic-ish
//! scene (smooth sky/ground gradients, hard building and HUD edges, window texture, low-amplitude
//! sensor grain) and the deliberately noisy worst case; `--content text` (or `all`) adds red/blue
//! glyphs on white, a saturated gradient and a 1-pixel colour checker:
//!
//! ```text
//! cargo run -p ferrous-link --example link_bench -- --quality 92,85,75 --content both --secs 30 --size 1920x1080 --fps 60
//! cargo run -p ferrous-link --example link_bench -- --codecs jpeg85,jpeg85-444 --content photo,text --secs 30 --size 1920x1080 --fps 60
//! ```
//!
//! The photographic row is the one the q92-vs-q85 decision uses; the noise row is the lower bound.
//! For 4:4:4 the photographic row **understates** the difference (it has little fine chroma); the
//! text row is the use case. The engine's L3 "+3.57 dB" is *not* a 4:4:4-vs-4:2:0 number: it
//! compares the GPU full-chroma path with the old CPU box-scaled path at 4:4:4 (1080p→720p).
//!
//! **Decision rule (a judgement call, not a measurement):** a quality step earns its bytes only if
//! the photographic row gains at least ~0.5 dB PSNR or ~0.002 SSIM; a row below ~35 dB PSNR or
//! ~0.98 SSIM is visibly short. A smaller gain does not justify +29% bytes / +31% CPU. For chroma,
//! compare Cb/Cr PSNR on the `text` row, where 4:2:0 actually loses.
//!
//! # Adaptive controller under real congestion
//!
//! Loopback never pushes back, so the controller's band only ever moves if a test throttles it. The
//! bench can put a local TCP proxy with a byte token bucket between sender and receiver: unlimited,
//! then a stated rate, then released. The run prints a 1 Hz quality series and the step timings:
//!
//! ```text
//! cargo run -p ferrous-link --example link_bench -- --quality 92 --content photo --secs 70 --throttle 45000 --throttle-after 10 --throttle-for 30
//! ```
//!
//! The proxy copies with one read and one write per 64 KB chunk and does token arithmetic per
//! chunk (no per-byte work); the reverse (receiver→sender) direction is unthrottled. It runs in
//! this process, so the row's CPU includes its few percent of a core, not a separate machine. The
//! bucket's burst is 100 ms of the rate (minimum 256 KB); when it runs dry the relay stops reading,
//! so the sender's kernel buffer fills and its writes genuinely block.
//!
//! **What pass looks like for q92 on a 1 GbE link:** every row reaches the target receiver frame
//! rate with "new picture" near 100% of display ticks; q92 ends at `quality 92` with `0 down`
//! steps; its `handoff_p95` is within a few ms of q85's on the same run; its `cpu` is within
//! run-to-run noise of q85's; and its Mbps stays well under 1000 (the audit bounds q92 at roughly
//! 100–160 Mbps). Loopback measures the encode/decode cost and the bytes per picture; the 1 GbE
//! headroom is the Mbps number, and a real two-machine run settles it if the NIC is the suspect.
//! If q92 shows down-steps, the `--adapt 0` run says whether the picture itself is too big
//! (`write_stall_ms`, `KB/picture`) or the controller reacted to a transient.
//!
//! # Other forms
//!
//! `--quality` takes a comma-separated list (or repeat the flag). Without it the old positional
//! form still works: `<codec> [secs] [WxH] [fps] [pin]`, where codec is `jpegNN` (e.g. `jpeg85`,
//! `jpeg92`), `jpegNN-444`, `lossless`, or `x264:<kbps>`. `--codecs jpeg85,jpeg85-444` selects
//! several codecs; with `--quality` or `--codecs`, the positional form starts at `[secs]`.
//! `--help` and `--dry-run` start nothing.
//!
//! Frames are pushed on a real-time schedule. The default content is the noisy worst case; the
//! photographic and text scenes are selected with `--content photo`, `text`, `both`, `all` or a
//! comma list.
//!
//! **No GPU is needed** for the JPEG/lossless rows: turbojpeg and LZ4 encode in-process and the
//! receiver is started without a D3D device. The `x264:` row needs FFmpeg on PATH. `--help` and
//! `--dry-run` touch neither the network nor an encoder.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};

const DEFAULT_CODEC: &str = "jpeg85";

/// What the bench sends. `Photo` is the representative case (`edges + texture + gradients`);
/// `Text` is the chroma case (small red/blue glyphs, saturated gradient, fine colour pattern);
/// `Noise` is the deliberate worst case (the historical synthetic source).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Content {
    Photo,
    Text,
    Noise,
}

impl Content {
    fn name(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Text => "text",
            Self::Noise => "noise",
        }
    }
}

/// One row of the run: the codec to configure, the content to send, and the label to print.
struct Scenario {
    label: String,
    codec: LinkCodec,
    content: Content,
}

/// A token-bucket throttle in front of the sender, for the adaptive-quality scenario.
#[derive(Clone, Copy)]
struct Throttle {
    /// Limited rate, kbit/s.
    kbps: u64,
    /// Seconds of unlimited run before the throttle starts.
    after: f64,
    /// Seconds the throttle stays on.
    hold: f64,
}

/// One 1 s sample of the throttle run.
struct SeriesSample {
    t: f64,
    phase: &'static str,
    quality: u32,
    estimate_kbps: u32,
    wire_kbps: u32,
    write_stall_ms: u32,
    recv_fps: f64,
    new_pct: f64,
    down_steps: u64,
    up_steps: u64,
}

/// A local TCP proxy between the sender and the receiver, with a byte token bucket on the
/// sender→receiver direction. The reverse (receiver→sender PING/PONG) is unthrottled. The bucket
/// costs one read and one write per 64 KB chunk plus a token computation per chunk; there is no
/// per-byte work. When the bucket runs dry the relay stops reading upstream, so the sender's
/// kernel send buffer fills and its writes genuinely block.
struct Proxy {
    port: u16,
    rate_bps: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

/// 100 ms of the limited rate, with a 256 KB floor.
fn throttle_burst_bytes(kbps: u64) -> u64 {
    ((kbps * 1000 / 8) / 10).max(256 * 1024)
}

impl Proxy {
    fn start(upstream_port: u16, kbps: u64) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let rate_bps = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let burst = throttle_burst_bytes(kbps);
        let rate = rate_bps.clone();
        let stopped = stop.clone();
        let join = std::thread::Builder::new()
            .name("link-throttle".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((client, _)) => {
                            let Ok(upstream) = TcpStream::connect(("127.0.0.1", upstream_port))
                            else {
                                continue;
                            };
                            let _ = client.set_nodelay(true);
                            let _ = upstream.set_nodelay(true);
                            let (Ok(client_rx), Ok(upstream_tx)) =
                                (client.try_clone(), upstream.try_clone())
                            else {
                                continue;
                            };
                            let forward_rate = rate.clone();
                            let forward_stop = stopped.clone();
                            std::thread::spawn(move || {
                                throttle_forward(
                                    upstream_tx,
                                    client_rx,
                                    forward_rate,
                                    burst,
                                    forward_stop,
                                );
                            });
                            let reverse_stop = stopped.clone();
                            std::thread::spawn(move || {
                                relay_reverse(client, upstream, reverse_stop);
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            port,
            rate_bps,
            stop,
            join: Some(join),
        })
    }

    /// 0 = unlimited.
    fn set_rate(&self, kbps: u64) {
        self.rate_bps
            .store(kbps.saturating_mul(1000) / 8, Ordering::Relaxed);
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake a blocking accept; the loop also polls every 5 ms.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn throttle_forward(
    mut from: TcpStream,
    mut to: TcpStream,
    rate: Arc<AtomicU64>,
    burst: u64,
    stop: Arc<AtomicBool>,
) {
    let _ = from.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = to.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf = vec![0u8; 64 * 1024];
    let mut tokens = burst as f64;
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        let mut off = 0;
        while off < n && !stop.load(Ordering::Relaxed) {
            let rate_bps = rate.load(Ordering::Relaxed);
            if rate_bps == 0 {
                if to.write_all(&buf[off..n]).is_err() {
                    return;
                }
                off = n;
                tokens = burst as f64;
                last = Instant::now();
                continue;
            }
            let now = Instant::now();
            tokens = (tokens + (now - last).as_secs_f64() * rate_bps as f64).min(burst as f64);
            last = now;
            if tokens < 1.0 {
                let wait = ((1.0 - tokens) / rate_bps as f64).min(0.02);
                std::thread::sleep(Duration::from_secs_f64(wait));
                continue;
            }
            let take = ((n - off) as f64).min(tokens).floor().max(1.0) as usize;
            if to.write_all(&buf[off..off + take]).is_err() {
                return;
            }
            tokens -= take as f64;
            off += take;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
    let _ = from.shutdown(std::net::Shutdown::Both);
}

fn relay_reverse(mut from: TcpStream, mut to: TcpStream, stop: Arc<AtomicBool>) {
    let _ = from.set_read_timeout(Some(Duration::from_secs(1)));
    let mut buf = vec![0u8; 16 * 1024];
    while !stop.load(Ordering::Relaxed) {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

fn phase_at(t: f64, throttle: Throttle) -> &'static str {
    if t < throttle.after {
        "unlimited"
    } else if t < throttle.after + throttle.hold {
        "throttle"
    } else {
        "release"
    }
}

/// Everything a row needs besides the frames.
struct Run {
    w: u32,
    h: u32,
    fps: u32,
    secs: u64,
    pin: String,
    /// Whether the adaptive controller will be on, as this process' environment says.
    adapt: bool,
    throttle: Option<Throttle>,
}

struct Invocation {
    scenarios: Vec<Scenario>,
    secs: u64,
    size: (u32, u32),
    fps: u32,
    pin: String,
    /// `Some` when `--adapt` forced the knob; `None` leaves `FERROUS_LINK_ADAPT` alone.
    adapt: Option<bool>,
    throttle: Option<Throttle>,
    dry_run: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invocation = match Invocation::parse(&args) {
        Ok(Some(invocation)) => invocation,
        Ok(None) => return,
        Err(error) => {
            eprintln!("link_bench: {error}\n");
            print_help();
            std::process::exit(2);
        }
    };

    // The sender reads the knob once per `LinkSender::start`, so setting it here applies to every
    // row in this process. This is the same escape hatch the product exposes, not a new default.
    if let Some(on) = invocation.adapt {
        std::env::set_var("FERROUS_LINK_ADAPT", if on { "1" } else { "0" });
    }
    let adapt = invocation.adapt.unwrap_or_else(adapt_enabled);
    let (w, h) = invocation.size;
    let rows = invocation
        .scenarios
        .iter()
        .map(|s| s.label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "link_bench | {w}x{h}@{} fps | {} s/row | adapt={} (FERROUS_LINK_ADAPT=0 disables) | rows: {rows}",
        invocation.fps,
        invocation.secs,
        if adapt { "on" } else { "off" },
    );
    println!(
        "quality = luma PSNR/SSIM + Cb/Cr PSNR of the first delivered picture vs its source \
         (8x8 box SSIM; chroma BT.601); worth-the-bytes line: >=0.5 dB or >=0.002 SSIM on the photo row (judgement, not a measurement)"
    );
    if let Some(throttle) = invocation.throttle {
        println!(
            "throttle: {} kbps, burst {} KB, on at {:.1}s for {:.1}s, then release; proxy on the sender->receiver path only",
            throttle.kbps,
            throttle_burst_bytes(throttle.kbps) / 1024,
            throttle.after,
            throttle.hold,
        );
    }
    if invocation.dry_run {
        println!("dry run: no sender, receiver, encoder or network started");
        return;
    }

    let n = if std::env::var_os("FERROUS_BENCH_STATIC").is_some() {
        1
    } else {
        16
    };
    let run = Run {
        w,
        h,
        fps: invocation.fps,
        secs: invocation.secs,
        pin: invocation.pin,
        adapt,
        throttle: invocation.throttle,
    };
    // One content at a time: the 16-frame 1080p source is ~130 MB, so it is dropped before the next
    // content is generated. Rows stay grouped by content, in the order the flags named them.
    let mut used: Vec<Content> = Vec::new();
    for scenario in &invocation.scenarios {
        if !used.contains(&scenario.content) {
            used.push(scenario.content);
        }
    }
    for content in used {
        let src = frames_for(content, w, h, n);
        for scenario in invocation.scenarios.iter().filter(|s| s.content == content) {
            run_row(scenario, &run, &src);
        }
    }
}

fn run_row(scenario: &Scenario, run: &Run, src: &[VideoFrame]) {
    let (w, h, fps) = (run.w, run.h, run.fps);
    let ffmpeg = ferrous_encode::ffmpeg::locate("");
    let sender = LinkSender::start(SenderConfig {
        name: "bench".into(),
        codec: scenario.codec.clone(),
        width: w,
        height: h,
        fps,
        port: 0,
        pin: run.pin.clone(),
        audio: false,
        ffmpeg: ffmpeg.clone(),
        external_stream: false,
    })
    .expect("start Link sender");
    let proxy = run
        .throttle
        .map(|throttle| Proxy::start(sender.port, throttle.kbps).expect("start throttle proxy"));
    let connect_port = proxy.as_ref().map_or(sender.port, |proxy| proxy.port);
    let rx = LinkReceiver::start(&format!("127.0.0.1:{connect_port}"), &run.pin, ffmpeg, None);
    // Wait for the connection.
    let t0 = Instant::now();
    while !rx.stats.connected.load(Ordering::Relaxed) && t0.elapsed() < Duration::from_secs(5) {
        sender.push_frame(&src[0]);
        std::thread::sleep(Duration::from_millis(20));
    }
    if !rx.stats.connected.load(Ordering::Relaxed) {
        eprintln!("{}: receiver did not connect within 5 s", scenario.label);
    }
    // Quality probe: every push before the timed loop is source frame 0, so the first picture the
    // receiver actually hands over has a known source. One extra push covers the case where the
    // connection was accepted after the last wait-loop push.
    sender.push_frame(&src[0]);
    let decoded_probe = first_picture(&rx, Duration::from_secs(2));
    let distortion = decoded_probe
        .as_ref()
        .filter(|f| f.width == w && f.height == h)
        .and_then(|f| measure_distortion(&src[0], f));
    if decoded_probe.is_none() {
        eprintln!("{}: no picture for the PSNR/SSIM probe", scenario.label);
    }
    let period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let secs = run.secs;
    // What a viewer sees: a 60 Hz "render loop" on the receiving side taking
    // the frame due at each tick. New picture every tick = smooth.
    let rx = std::sync::Arc::new(rx);
    let live_ticks = Arc::new(AtomicU32::new(0));
    let live_fresh = Arc::new(AtomicU32::new(0));
    let shown = {
        let rx = rx.clone();
        let live_ticks = live_ticks.clone();
        let live_fresh = live_fresh.clone();
        std::thread::spawn(move || {
            let (mut ticks, mut fresh, mut last): (u32, u32, Option<std::sync::Arc<Vec<u8>>>) =
                (0, 0, None);
            let t0 = Instant::now();
            let mut next = Instant::now();
            while t0.elapsed() < Duration::from_secs(secs) {
                next += Duration::from_secs_f64(1.0 / 60.0);
                if let Some(f) = rx.latest_frame() {
                    ticks += 1;
                    live_ticks.fetch_add(1, Ordering::Relaxed);
                    if !last
                        .as_ref()
                        .is_some_and(|l| std::sync::Arc::ptr_eq(l, &f.data))
                    {
                        fresh += 1;
                        live_fresh.fetch_add(1, Ordering::Relaxed);
                        last = Some(f.data.clone());
                    }
                }
                if let Some(d) = next.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
            }
            (ticks, fresh)
        })
    };
    let cpu_start = process_cpu::seconds();
    let start = Instant::now();
    let base = (
        rx.stats.frames.load(Ordering::Relaxed),
        sender.stats.frames_dropped.load(Ordering::Relaxed),
        sender.stats.frames_skipped.load(Ordering::Relaxed),
        sender.stats.frames_sent.load(Ordering::Relaxed),
        sender.stats.wire_bytes.load(Ordering::Relaxed),
    );
    let mut next = Instant::now();
    let mut i = 0usize;
    let mut disconnects = 0;
    let mut was_connected = true;
    let mut lat_sum = 0u64;
    let mut lat_n = 0u64;
    let mut quality_min = u32::MAX;
    let mut last_sample = Instant::now();
    let mut series: Vec<SeriesSample> = Vec::new();
    let mut last_series = Instant::now();
    let mut last_series_got = rx.stats.frames.load(Ordering::Relaxed);
    let mut last_series_ticks = live_ticks.load(Ordering::Relaxed);
    let mut last_series_fresh = live_fresh.load(Ordering::Relaxed);
    let mut throttle_on_at = None;
    let mut throttle_off_at = None;
    while start.elapsed() < Duration::from_secs(run.secs) {
        sender.push_frame(&src[i % src.len()]);
        i += 1;
        next += period;
        if let (Some(throttle), Some(proxy)) = (run.throttle, proxy.as_ref()) {
            let elapsed = start.elapsed().as_secs_f64();
            if throttle_on_at.is_none() && elapsed >= throttle.after {
                proxy.set_rate(throttle.kbps);
                throttle_on_at = Some(elapsed);
            }
            if throttle_off_at.is_none() && elapsed >= throttle.after + throttle.hold {
                proxy.set_rate(0);
                throttle_off_at = Some(elapsed);
            }
        }
        let c = rx.stats.connected.load(Ordering::Relaxed);
        if was_connected && !c {
            disconnects += 1;
        }
        was_connected = c;
        if last_sample.elapsed() >= Duration::from_millis(250) {
            last_sample = Instant::now();
            lat_sum += rx.stats.latency_ms.load(Ordering::Relaxed) as u64;
            lat_n += 1;
            // The controller publishes at 1 Hz; sampling faster keeps a short dip from hiding
            // behind the end-of-run value.
            let q = sender.stats.quality.load(Ordering::Relaxed);
            quality_min = quality_min.min(q);
        }
        if let Some(throttle) = run
            .throttle
            .filter(|_| last_series.elapsed() >= Duration::from_secs(1))
        {
            let dt = last_series.elapsed().as_secs_f64();
            let t = start.elapsed().as_secs_f64();
            let got = rx.stats.frames.load(Ordering::Relaxed);
            let ticks = live_ticks.load(Ordering::Relaxed);
            let fresh = live_fresh.load(Ordering::Relaxed);
            let tick_delta = ticks.saturating_sub(last_series_ticks);
            series.push(SeriesSample {
                t,
                phase: phase_at(t, throttle),
                quality: sender.stats.quality.load(Ordering::Relaxed),
                estimate_kbps: sender.stats.estimate_kbps.load(Ordering::Relaxed),
                wire_kbps: sender.stats.wire_kbps.load(Ordering::Relaxed),
                write_stall_ms: sender.stats.write_stall_ms.load(Ordering::Relaxed),
                recv_fps: got.saturating_sub(last_series_got) as f64 / dt,
                new_pct: if tick_delta == 0 {
                    0.0
                } else {
                    f64::from(fresh.saturating_sub(last_series_fresh)) * 100.0
                        / f64::from(tick_delta)
                },
                down_steps: sender.stats.quality_down_steps.load(Ordering::Relaxed),
                up_steps: sender.stats.quality_up_steps.load(Ordering::Relaxed),
            });
            last_series = Instant::now();
            last_series_got = got;
            last_series_ticks = ticks;
            last_series_fresh = fresh;
        }
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    let el = start.elapsed().as_secs_f64();
    let got = rx.stats.frames.load(Ordering::Relaxed) - base.0;
    let dropped = sender.stats.frames_dropped.load(Ordering::Relaxed) - base.1;
    let skipped = sender.stats.frames_skipped.load(Ordering::Relaxed) - base.2;
    let sent = sender.stats.frames_sent.load(Ordering::Relaxed) - base.3;
    let wire = sender.stats.wire_bytes.load(Ordering::Relaxed) - base.4;
    let errors = rx.stats.decode_errors.load(Ordering::Relaxed);
    let (ticks, fresh) = shown.join().unwrap();

    let quality = sender.stats.quality.load(Ordering::Relaxed);
    let quality_target = sender.stats.quality_target.load(Ordering::Relaxed);
    let quality_floor = sender.stats.quality_floor.load(Ordering::Relaxed);
    let down_steps = sender.stats.quality_down_steps.load(Ordering::Relaxed);
    let up_steps = sender.stats.quality_up_steps.load(Ordering::Relaxed);
    let estimate_kbps = sender.stats.estimate_kbps.load(Ordering::Relaxed);
    let wire_kbps = sender.stats.wire_kbps.load(Ordering::Relaxed);
    let write_stall_ms = sender.stats.write_stall_ms.load(Ordering::Relaxed);
    let quality_min = if quality_min == u32::MAX {
        quality
    } else {
        quality_min
    };
    let kb_per_picture = wire as f64 / sent.max(1) as f64 / 1024.0;
    let handoff = rx.stats.handoff_latency().unwrap_or_default();
    let (p50, p95) = (
        handoff.p50_us as f64 / 1000.0,
        handoff.p95_us as f64 / 1000.0,
    );
    let max = handoff.max_us as f64 / 1000.0;
    let fresh_pct = f64::from(fresh) * 100.0 / f64::from(ticks.max(1));
    // Total process CPU (sender encode + receiver decode + the consumer thread), as a percentage of
    // one core. Load on the machine makes the wall-clock/p95 numbers contended; this is the work
    // this process actually did.
    let cpu = match (cpu_start, process_cpu::seconds()) {
        (Some(start), Some(end)) => format!("{:.0}% of one core", (end - start) / el * 100.0),
        _ => "n/a".to_string(),
    };
    let metrics = match distortion {
        Some(d) => format!(
            "psnr {:.2} dB, ssim {:.4}, cb_psnr {:.2} dB, cr_psnr {:.2} dB (luma+chroma)",
            d.psnr, d.ssim, d.cb_psnr, d.cr_psnr
        ),
        None => "psnr n/a, ssim n/a, cb_psnr n/a, cr_psnr n/a".to_string(),
    };
    println!(
        "{label:<18} adapt={adapt:<3} {w}x{h}@{fps} | recv {recv:5.1} fps | new picture {fresh_pct:5.1}% of 60 Hz ticks | sender skipped {skip:4.1}/s dropped {drop:4.1}/s | quality {quality} (quality_target {quality_target}, quality_floor {quality_floor}, min {quality_min}) | quality_down_steps {down_steps}, quality_up_steps {up_steps} | estimate_kbps {estimate_kbps}, wire_kbps {wire_kbps}, write_stall_ms {write_stall_ms} | {kb_per_picture:6.1} KB/picture | {metrics} | handoff_p95 {p95:5.2} ms (p50 {p50:5.2}, max {max:5.2}, {samples} samples) | {mbps:6.1} Mbps | cpu {cpu} | latency ~{lat} ms | decode errors/skips {errors} | disconnects {disconnects}",
        label = scenario.label,
        adapt = if run.adapt { "on" } else { "off" },
        recv = got as f64 / el,
        skip = skipped as f64 / el,
        drop = dropped as f64 / el,
        samples = handoff.samples,
        mbps = wire as f64 * 8.0 / el / 1e6,
        lat = lat_sum / lat_n.max(1),
    );
    println!(
        "{label:<18} receive timing: {}",
        rx.stats.stats_line(),
        label = scenario.label,
    );
    println!(
        "{label:<18} sender timing: {} | queue_cuts {} clients {}",
        sender.stats.stats_line(),
        sender.stats.queue_cuts.load(Ordering::Relaxed),
        sender.stats.clients.load(Ordering::Relaxed),
        label = scenario.label,
    );
    if let Some(throttle) = run.throttle {
        let target = sender.stats.quality_target.load(Ordering::Relaxed);
        let floor = sender.stats.quality_floor.load(Ordering::Relaxed);
        let on = throttle_on_at.unwrap_or(throttle.after);
        let off = throttle_off_at;
        let first_down = series
            .iter()
            .find(|s| s.t >= on && s.quality < target)
            .map(|s| s.t);
        let at_floor = series
            .iter()
            .find(|s| s.t >= on && s.quality <= floor)
            .map(|s| s.t);
        let recovered = off.and_then(|off| {
            series
                .iter()
                .find(|s| s.t >= off && s.quality >= target)
                .map(|s| s.t)
        });
        let mut reversals = 0;
        let mut last_dir = 0i32;
        let mut prev = target;
        for s in series.iter().filter(|s| s.t >= on) {
            if s.quality != prev {
                let dir = if s.quality < prev { -1 } else { 1 };
                if last_dir != 0 && dir != last_dir {
                    reversals += 1;
                }
                last_dir = dir;
                prev = s.quality;
            }
        }
        let when = |t: Option<f64>| match t {
            Some(t) => format!("{t:.2}s"),
            None => "n/a".to_string(),
        };
        let since = |t: Option<f64>, base: f64| match t {
            Some(t) => format!("{:.2}s", t - base),
            None => "n/a".to_string(),
        };
        println!(
            "{label:<18} throttle: {} kbps, burst {} KB, on at {:.2}s for {:.1}s, released at {}",
            throttle.kbps,
            throttle_burst_bytes(throttle.kbps) / 1024,
            on,
            throttle.hold,
            off.map_or("n/a".to_string(), |t| format!("{t:.2}s")),
            label = scenario.label,
        );
        for s in &series {
            println!(
                "{label:<18} t={:6.1}s {:<9} q={:3} estimate_kbps={:7} wire_kbps={:7} write_stall_ms={:3} recv={:5.1} fps new={:5.1}% steps={}/{}",
                s.t,
                s.phase,
                s.quality,
                s.estimate_kbps,
                s.wire_kbps,
                s.write_stall_ms,
                s.recv_fps,
                s.new_pct,
                s.down_steps,
                s.up_steps,
                label = scenario.label,
            );
        }
        println!(
            "{label:<18} throttle timeline: first_down={} ({}) floor={} ({}) recovered={} ({}) reversals={reversals} final_steps={}/{}",
            when(first_down),
            since(first_down, on),
            when(at_floor),
            since(at_floor, on),
            when(recovered),
            off.map_or("n/a".to_string(), |off| since(recovered, off)),
            sender.stats.quality_down_steps.load(Ordering::Relaxed),
            sender.stats.quality_up_steps.load(Ordering::Relaxed),
            label = scenario.label,
        );
    }
}

fn frames_for(content: Content, w: u32, h: u32, n: usize) -> Vec<VideoFrame> {
    match content {
        Content::Photo => photo_frames(w, h, n),
        Content::Text => text_frames(w, h, n),
        Content::Noise => noise_frames(w, h, n),
    }
}

/// The historical worst case: per-pixel noise plus a moving box. Every quality looks bad here.
fn noise_frames(w: u32, h: u32, n: usize) -> Vec<VideoFrame> {
    // Deterministic noise.
    let mut seed = 0x1234_5678u32;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let tex: Vec<u8> = (0..(w * h) as usize)
        .map(|_| (rnd() & 0x3f) as u8)
        .collect();
    (0..n)
        .map(|k| {
            let mut d = vec![0u8; (w * h * 4) as usize];
            let shift = k * 7;
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let i = (y * w as usize + x) * 4;
                    let t = tex[(y * w as usize + (x + shift) % w as usize) % tex.len()];
                    // Gradient sky/ground plus texture plus a moving bright box.
                    let in_box = (x + shift * 3) % w as usize > 400
                        && (x + shift * 3) % (w as usize) < 700
                        && y > h as usize / 3
                        && y < h as usize / 2;
                    d[i] = (x * 255 / w as usize) as u8 / 2 + t;
                    d[i + 1] = (y * 255 / h as usize) as u8 / 2 + t;
                    d[i + 2] = if in_box { 240 } else { 60 + t };
                    d[i + 3] = 255;
                }
            }
            VideoFrame::new(w, h, d)
        })
        .collect()
}

/// A photographic-ish scene: smooth sky/ground gradients, hard building and HUD edges, window
/// texture, and low-amplitude sensor grain. Not a flat test pattern (which makes every quality look
/// good) and not pure noise (which makes every quality look bad).
fn photo_frames(w: u32, h: u32, n: usize) -> Vec<VideoFrame> {
    let mut wave = [0f32; 256];
    for (i, v) in wave.iter_mut().enumerate() {
        *v = ((i as f32 / 256.0) * std::f32::consts::TAU).sin();
    }
    let (wf, hf) = (w as f32, h as f32);
    let horizon = hf * 0.56;
    (0..n)
        .map(|k| {
            let mut d = vec![0u8; (w * h * 4) as usize];
            let shift = (k * 9) as isize;
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let fy = y as f32 / hf;
                    let (mut r, mut g, mut b);
                    if (y as f32) < horizon {
                        let t = y as f32 / horizon;
                        r = 35.0 + 115.0 * t;
                        g = 75.0 + 120.0 * t;
                        b = 155.0 + 70.0 * t;
                        // Smooth sun glow.
                        let dx = x as f32 / wf - 0.72;
                        let dy = (fy - 0.20) * 1.6;
                        let glow = (1.0 - (dx * dx + dy * dy) / 0.018).max(0.0);
                        r += 150.0 * glow;
                        g += 110.0 * glow;
                        b += 35.0 * glow;
                    } else {
                        let t = (y as f32 - horizon) / (hf - horizon);
                        let ripple = wave[((x / 24 + (y - horizon as usize) / 12) as isize + shift)
                            .rem_euclid(256) as usize];
                        r = 55.0 + 35.0 * t + 6.0 * ripple;
                        g = 80.0 - 22.0 * t + 8.0 * ripple;
                        b = 42.0 + 8.0 * t + 4.0 * ripple;
                    }
                    if let Some((br, bg, bb)) =
                        tower(x as isize, y as isize, w as isize, h as isize, shift)
                    {
                        (r, g, b) = (br, bg, bb);
                    }
                    // Hard-edged HUD bar with text-like blocks.
                    if (y as f32) > hf * 0.86
                        && (y as f32) < hf * 0.94
                        && (x as f32) > wf * 0.04
                        && (x as f32) < wf * 0.40
                    {
                        if x % 14 < 9 && y % 12 < 6 {
                            (r, g, b) = (235.0, 235.0, 225.0);
                        } else {
                            (r, g, b) = (12.0, 14.0, 16.0);
                        }
                    }
                    // Low-amplitude sensor grain: deterministic, per pixel, ±1.9.
                    let mut hs = (x as u32).wrapping_mul(0x9E37_79B1)
                        ^ (y as u32).wrapping_mul(0x85EB_CA77)
                        ^ (k as u32).wrapping_mul(0xC2B2_AE3D);
                    hs ^= hs >> 15;
                    hs = hs.wrapping_mul(0x2C1B_3C6D);
                    hs ^= hs >> 12;
                    let grain = ((hs & 15) as f32 - 7.5) * 0.25;
                    let i = (y * w as usize + x) * 4;
                    d[i] = (b + grain).clamp(0.0, 255.0) as u8;
                    d[i + 1] = (g + grain).clamp(0.0, 255.0) as u8;
                    d[i + 2] = (r + grain).clamp(0.0, 255.0) as u8;
                    d[i + 3] = 255;
                }
            }
            VideoFrame::new(w, h, d)
        })
        .collect()
}

/// Three towers with hard edges and a lit-window pattern, moving with the frame index.
fn tower(x: isize, y: isize, w: isize, h: isize, shift: isize) -> Option<(f32, f32, f32)> {
    let horizon = (h as f32 * 0.56) as isize;
    let towers = [
        (
            (w as f32 * 0.06) as isize + shift,
            (w as f32 * 0.17) as isize + shift,
            (h as f32 * 0.30) as isize,
        ),
        (
            (w as f32 * 0.21) as isize - shift / 2,
            (w as f32 * 0.31) as isize - shift / 2,
            (h as f32 * 0.24) as isize,
        ),
        (
            (w as f32 * 0.42) as isize + shift / 3,
            (w as f32 * 0.49) as isize + shift / 3,
            (h as f32 * 0.38) as isize,
        ),
    ];
    for (i, (x0, x1, top)) in towers.iter().enumerate() {
        if x >= *x0 && x < *x1 && y >= *top && y < horizon {
            let window = (x - *x0).rem_euclid(10) < 3 && (y - *top).rem_euclid(12) < 5;
            let (r, g, b) = match i {
                0 => (38.0, 42.0, 52.0),
                1 => (58.0, 50.0, 46.0),
                _ => (46.0, 54.0, 48.0),
            };
            return Some(if window {
                (210.0, 205.0, 170.0)
            } else {
                (r, g, b)
            });
        }
    }
    None
}

/// The chroma case: red/blue glyph-like blocks on a white field, a saturated gradient bar, thin
/// coloured rules and a 1-pixel colour checker. 4:2:0 cannot represent the fine chroma edges; a
/// photographic scene understates that difference.
fn text_frames(w: u32, h: u32, n: usize) -> Vec<VideoFrame> {
    let (wi, hi) = (w as isize, h as isize);
    let (header0, header1) = (hi * 7 / 100, hi * 15 / 100);
    let (body0, body1) = (hi * 24 / 100, hi * 66 / 100);
    let (patch0x, patch1x) = (wi * 6 / 100, wi * 20 / 100);
    let (patch0y, patch1y) = (hi * 74 / 100, hi * 84 / 100);
    let (bar0x, bar1x) = (wi * 75 / 100, wi * 95 / 100);
    let (bar0y, bar1y) = (hi * 7 / 100, hi * 93 / 100);
    (0..n)
        .map(|k| {
            let mut d = vec![0u8; (w * h * 4) as usize];
            let shift = (k * 5) as isize;
            for y in 0..h as usize {
                let yi = y as isize;
                for x in 0..w as usize {
                    let xi = x as isize;
                    let tx = (xi - shift).rem_euclid(wi);
                    let gy = y as f32 / h as f32;
                    let (mut r, mut g, mut b) =
                        (244.0 - 6.0 * gy, 243.0 - 5.0 * gy, 240.0 - 7.0 * gy);
                    // Black heading glyphs.
                    if yi >= header0 && yi < header1 && tx >= wi * 4 / 100 && tx < wi * 62 / 100 {
                        let cell = tx / 24;
                        let ly = yi - header0;
                        if cell % 6 != 0
                            && tx % 24 < 15
                            && ly > (header1 - header0) / 5
                            && ly < header1 - header0 - (header1 - header0) / 5
                        {
                            (r, g, b) = (18.0, 18.0, 20.0);
                        }
                    }
                    // Small red body text: the 4:2:0 chroma stressor.
                    if tx >= wi * 4 / 100 && tx < wi * 70 / 100 && yi >= body0 && yi < body1 {
                        let line = (yi - body0) / 48;
                        let ly = (yi - body0) % 48;
                        if line % 2 == 0 && (4..24).contains(&ly) {
                            let cell = tx / 12;
                            let hsh = noise32(cell as u32 * 7 + line as u32 * 131 + k as u32 * 977);
                            if tx % 12 < 8 && !hsh.is_multiple_of(5) {
                                (r, g, b) = (205.0, 26.0, 36.0);
                            }
                        }
                    }
                    // A blue line below the copy block.
                    if tx >= wi * 4 / 100 && tx < wi * 45 / 100 && yi >= body1 && yi < body1 + 34 {
                        let ly = yi - body1;
                        if (4..24).contains(&ly) {
                            let cell = tx / 11;
                            let hsh = noise32(cell as u32 * 13 + k as u32 * 313);
                            if tx % 11 < 7 && !hsh.is_multiple_of(4) {
                                (r, g, b) = (22.0, 52.0, 210.0);
                            }
                        }
                    }
                    // Saturated gradient with thin green chroma lines.
                    if xi >= bar0x && xi < bar1x && yi >= bar0y && yi < bar1y {
                        let t = (yi - bar0y) as f32 / (bar1y - bar0y).max(1) as f32;
                        r = 255.0 * (1.0 - t);
                        g = 255.0 * (1.0 - (2.0 * t - 1.0).abs());
                        b = 255.0 * t;
                        if (xi - bar0x) % 24 < 3 {
                            (r, g, b) = (20.0, 235.0, 45.0);
                        }
                    }
                    // 1-pixel colour checker: 4:2:0 averages it to a muddy blend.
                    if xi >= patch0x && xi < patch1x && yi >= patch0y && yi < patch1y {
                        (r, g, b) = match (x + y) & 3 {
                            0 => (230.0, 20.0, 30.0),
                            1 => (20.0, 40.0, 230.0),
                            2 => (20.0, 220.0, 60.0),
                            _ => (240.0, 240.0, 40.0),
                        };
                    }
                    // 1-pixel coloured rules on the white field.
                    if yi >= hi * 68 / 100
                        && yi < hi * 71 / 100
                        && xi >= wi * 48 / 100
                        && xi < wi * 73 / 100
                        && yi % 6 == 0
                    {
                        (r, g, b) = if xi % 2 == 0 {
                            (235.0, 30.0, 40.0)
                        } else {
                            (30.0, 40.0, 235.0)
                        };
                    }
                    let i = (y * w as usize + x) * 4;
                    d[i] = b.clamp(0.0, 255.0) as u8;
                    d[i + 1] = g.clamp(0.0, 255.0) as u8;
                    d[i + 2] = r.clamp(0.0, 255.0) as u8;
                    d[i + 3] = 255;
                }
            }
            VideoFrame::new(w, h, d)
        })
        .collect()
}

fn noise32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// The first picture the receiver hands over within `timeout`.
fn first_picture(rx: &LinkReceiver, timeout: Duration) -> Option<VideoFrame> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(frame) = rx.latest_frame() {
            return Some(frame);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Luma PSNR, luma SSIM (8×8 non-overlapping blocks, box window) and Cb/Cr PSNR of `decoded`
/// against `source`. Luma is BT.709 weights; chroma is BT.601 full range (the JPEG colour space).
/// Chroma PSNR is what sees 4:2:0: luma-only cannot.
struct Distortion {
    psnr: f64,
    ssim: f64,
    cb_psnr: f64,
    cr_psnr: f64,
}

fn measure_distortion(source: &VideoFrame, decoded: &VideoFrame) -> Option<Distortion> {
    let (w, h) = (source.width as usize, source.height as usize);
    if (decoded.width as usize, decoded.height as usize) != (w, h)
        || source.data.len() < w * h * 4
        || decoded.data.len() < w * h * 4
    {
        return None;
    }
    let luma = |px: &[u8]| {
        0.0722 * f64::from(px[0]) + 0.7152 * f64::from(px[1]) + 0.2126 * f64::from(px[2])
    };
    let ycbcr = |px: &[u8]| {
        let (r, g, b) = (f64::from(px[2]), f64::from(px[1]), f64::from(px[0]));
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b + 128.0;
        let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b + 128.0;
        (y, cb, cr)
    };
    let psnr_of = |mse: f64| {
        if mse <= 1e-9 {
            99.0
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }
    };
    let (mut sse_y, mut sse_cb, mut sse_cr, mut pixels) = (0.0, 0.0, 0.0, 0u64);
    for (a, b) in source
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(decoded.data.as_chunks::<4>().0.iter())
    {
        let (ya, cba, cra) = ycbcr(a);
        let (yb, cbb, crb) = ycbcr(b);
        sse_y += (ya - yb) * (ya - yb);
        sse_cb += (cba - cbb) * (cba - cbb);
        sse_cr += (cra - crb) * (cra - crb);
        pixels += 1;
    }
    let n = pixels as f64;
    let psnr = psnr_of(sse_y / n);

    let c1 = (0.01 * 255.0f64).powi(2);
    let c2 = (0.03 * 255.0f64).powi(2);
    let (mut total, mut blocks) = (0.0, 0u64);
    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            let y1 = (by + 8).min(h);
            let x1 = (bx + 8).min(w);
            let (mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in by..y1 {
                for x in bx..x1 {
                    let i = (y * w + x) * 4;
                    let a = luma(&source.data[i..i + 4]);
                    let b = luma(&decoded.data[i..i + 4]);
                    sx += a;
                    sy += b;
                    sxx += a * a;
                    syy += b * b;
                    sxy += a * b;
                }
            }
            let n = ((x1 - bx) * (y1 - by)) as f64;
            let (mx, my) = (sx / n, sy / n);
            let vx = (sxx / n - mx * mx).max(0.0);
            let vy = (syy / n - my * my).max(0.0);
            let cov = sxy / n - mx * my;
            total += ((2.0 * mx * my + c1) * (2.0 * cov + c2))
                / ((mx * mx + my * my + c1) * (vx + vy + c2));
            blocks += 1;
        }
    }
    Some(Distortion {
        psnr,
        ssim: total / blocks as f64,
        cb_psnr: psnr_of(sse_cb / n),
        cr_psnr: psnr_of(sse_cr / n),
    })
}

/// This process' CPU time, for the q92-vs-q85 encode+decode question.
///
/// The sender's encode workers, the receiver's decoder and the consumer all live in this process,
/// so their sum is the cost the product pays for a Link on this machine. Windows'
/// `GetProcessTimes` is linked directly so the example needs no extra crate feature; elsewhere
/// the column reads `n/a`.
mod process_cpu {
    #[cfg(windows)]
    pub fn seconds() -> Option<f64> {
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        impl FileTime {
            fn to_u64(self) -> u64 {
                (u64::from(self.high) << 32) | u64::from(self.low)
            }
        }
        #[link(name = "kernel32")]
        extern "system" {
            #[link_name = "GetCurrentProcess"]
            fn get_current_process() -> isize;
            #[link_name = "GetProcessTimes"]
            fn get_process_times(
                process: isize,
                creation: *mut FileTime,
                exit: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let (mut creation, mut exit, mut kernel, mut user) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        // SAFETY: the pseudo-handle and the four out-pointers are valid for the call, which only
        // writes the FILETIMEs; success is checked before the kernel/user values are read.
        let ok = unsafe {
            get_process_times(
                get_current_process(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        (ok != 0).then(|| (kernel.to_u64() + user.to_u64()) as f64 / 1e7)
    }

    #[cfg(not(windows))]
    pub fn seconds() -> Option<f64> {
        None
    }
}

impl Invocation {
    /// `Ok(None)` means `--help` was printed. Errors are shown with the usage text by `main`.
    fn parse(args: &[String]) -> Result<Option<Self>, String> {
        if args.iter().any(|a| a == "--help" || a == "-h") {
            print_help();
            return Ok(None);
        }
        let mut qualities: Vec<u8> = Vec::new();
        let mut secs_flag = None;
        let mut size_flag = None;
        let mut fps_flag = None;
        let mut pin_flag = None;
        let mut adapt = None;
        let mut content_arg = None;
        let mut codecs_flag: Option<String> = None;
        let mut throttle_kbps: Option<u64> = None;
        let mut throttle_after = 10.0f64;
        let mut throttle_for = 25.0f64;
        let mut dry_run = false;
        let mut positional: Vec<String> = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            match flag {
                "--dry-run" => dry_run = true,
                "--quality" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    for part in value.split(',') {
                        qualities.push(parse_quality(part)?);
                    }
                }
                "--adapt" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    adapt = Some(match value.as_str() {
                        "0" | "off" => false,
                        "1" | "on" => true,
                        other => {
                            return Err(format!("--adapt: expected 0/1 or on/off, got {other}"));
                        }
                    });
                }
                "--secs" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    secs_flag = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--secs: bad number {value}"))?,
                    );
                }
                "--size" => {
                    size_flag = Some(parse_size(&take_value(args, &mut i, inline, flag)?)?);
                }
                "--fps" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    fps_flag = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--fps: bad number {value}"))?,
                    );
                }
                "--pin" => pin_flag = Some(take_value(args, &mut i, inline, flag)?),
                "--content" => content_arg = Some(take_value(args, &mut i, inline, flag)?),
                "--codecs" => codecs_flag = Some(take_value(args, &mut i, inline, flag)?),
                "--throttle" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    throttle_kbps = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--throttle: bad number {value}"))?,
                    );
                }
                "--throttle-after" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    throttle_after = value
                        .parse()
                        .map_err(|_| format!("--throttle-after: bad number {value}"))?;
                }
                "--throttle-for" => {
                    let value = take_value(args, &mut i, inline, flag)?;
                    throttle_for = value
                        .parse()
                        .map_err(|_| format!("--throttle-for: bad number {value}"))?;
                }
                _ if flag.starts_with("--") => {
                    return Err(format!("unknown option {flag}"));
                }
                _ => positional.push(arg.clone()),
            }
            i += 1;
        }

        // Without `--quality` or `--codecs` the first positional is the codec, exactly as before.
        let mut pos = positional.iter();
        let positional_codec = if qualities.is_empty() && codecs_flag.is_none() {
            Some(pos.next().cloned().unwrap_or_else(|| DEFAULT_CODEC.into()))
        } else {
            None
        };
        let secs = match secs_flag {
            Some(secs) => secs,
            None => match pos.next() {
                Some(value) => value
                    .parse()
                    .map_err(|_| format!("seconds: bad number {value}"))?,
                None => 10,
            },
        };
        let size = match size_flag {
            Some(size) => size,
            None => match pos.next() {
                Some(value) => parse_size(value)?,
                None => (1920, 1080),
            },
        };
        let fps = match fps_flag {
            Some(fps) => fps,
            None => match pos.next() {
                Some(value) => value
                    .parse()
                    .map_err(|_| format!("fps: bad number {value}"))?,
                None => 60,
            },
        };
        let pin = match pin_flag {
            Some(pin) => pin,
            None => pos.next().cloned().unwrap_or_default(),
        };
        if let Some(extra) = pos.next() {
            return Err(format!("unexpected argument {extra}"));
        }
        if secs == 0 {
            return Err("seconds must be at least 1".into());
        }
        if fps == 0 {
            return Err("fps must be at least 1".into());
        }
        let (w, h) = size;
        if w == 0 || h == 0 {
            return Err("size must be WxH with non-zero sides".into());
        }
        let throttle = match throttle_kbps {
            Some(kbps) => {
                if kbps == 0 {
                    return Err("--throttle must be greater than 0 kbps".into());
                }
                if !throttle_after.is_finite() || throttle_after < 0.0 {
                    return Err("--throttle-after must be a finite number >= 0".into());
                }
                if !throttle_for.is_finite() || throttle_for < 1.0 {
                    return Err("--throttle-for must be a finite number >= 1".into());
                }
                let total = throttle_after + throttle_for;
                if (secs as f64) < total + 5.0 {
                    return Err(format!(
                        "--secs must be at least {:.0} s to cover the throttle and 5 s of release",
                        total + 5.0
                    ));
                }
                Some(Throttle {
                    kbps,
                    after: throttle_after,
                    hold: throttle_for,
                })
            }
            None => None,
        };

        let contents = parse_contents(content_arg.as_deref())?;
        let explicit_codecs: Vec<String> = if let Some(list) = codecs_flag {
            if !qualities.is_empty() {
                return Err("use --codecs or --quality, not both".into());
            }
            let names: Vec<String> = list
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect();
            if names.is_empty() {
                return Err("--codecs needs at least one codec".into());
            }
            names
        } else if let Some(name) = positional_codec {
            vec![name]
        } else {
            Vec::new()
        };
        let codecs: Vec<(String, LinkCodec)> = if explicit_codecs.is_empty() {
            qualities
                .into_iter()
                .map(|quality| {
                    (
                        format!("jpeg{quality}"),
                        LinkCodec::Jpeg {
                            quality,
                            full_chroma: false,
                        },
                    )
                })
                .collect()
        } else {
            explicit_codecs
                .iter()
                .map(|name| codec_for_name(name))
                .collect::<Result<Vec<_>, _>>()?
        };
        let prefix = contents.len() > 1 || contents[0] != Content::Noise;
        let scenarios = contents
            .iter()
            .flat_map(|content| {
                codecs.iter().map(move |(label, codec)| Scenario {
                    label: if prefix {
                        format!("{}-{label}", content.name())
                    } else {
                        label.clone()
                    },
                    codec: codec.clone(),
                    content: *content,
                })
            })
            .collect();
        Ok(Some(Self {
            scenarios,
            secs,
            size,
            fps,
            pin,
            adapt,
            throttle,
            dry_run,
        }))
    }
}

fn take_value(
    args: &[String],
    i: &mut usize,
    inline: Option<String>,
    flag: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_quality(value: &str) -> Result<u8, String> {
    let quality: u8 = value
        .trim()
        .parse()
        .map_err(|_| format!("--quality: bad number {value}"))?;
    if !(1..=100).contains(&quality) {
        return Err(format!("--quality: {quality} is outside 1..=100"));
    }
    Ok(quality)
}

fn parse_contents(value: Option<&str>) -> Result<Vec<Content>, String> {
    let Some(value) = value else {
        return Ok(vec![Content::Noise]);
    };
    let mut out = Vec::new();
    for part in value.split(',') {
        match part.trim() {
            "photo" => push_unique(&mut out, Content::Photo),
            "text" | "chroma" => push_unique(&mut out, Content::Text),
            "noise" => push_unique(&mut out, Content::Noise),
            "both" => {
                push_unique(&mut out, Content::Photo);
                push_unique(&mut out, Content::Noise);
            }
            "all" => {
                push_unique(&mut out, Content::Photo);
                push_unique(&mut out, Content::Noise);
                push_unique(&mut out, Content::Text);
            }
            other => {
                return Err(format!(
                    "--content: expected photo, text, noise, both, all or a comma list, got {other}"
                ));
            }
        }
    }
    if out.is_empty() {
        return Err("--content: no content selected".into());
    }
    Ok(out)
}

fn push_unique(out: &mut Vec<Content>, content: Content) {
    if !out.contains(&content) {
        out.push(content);
    }
}

fn parse_size(value: &str) -> Result<(u32, u32), String> {
    let (w, h) = value
        .split_once('x')
        .or_else(|| value.split_once('X'))
        .ok_or_else(|| format!("size {value} is not WxH"))?;
    let parse = |side: &str| {
        side.parse::<u32>()
            .map_err(|_| format!("size {value} has a bad number {side}"))
    };
    Ok((parse(w)?, parse(h)?))
}

fn codec_for_name(name: &str) -> Result<(String, LinkCodec), String> {
    if let Some(rest) = name.strip_prefix("jpeg") {
        let (digits, full_chroma) = match rest.strip_suffix("-444") {
            Some(digits) => (digits, true),
            None => (rest, false),
        };
        let quality: u8 = digits
            .parse()
            .map_err(|_| format!("bad JPEG quality in codec {name}"))?;
        if !(1..=100).contains(&quality) {
            return Err(format!("JPEG quality {quality} is outside 1..=100"));
        }
        return Ok((
            name.to_string(),
            LinkCodec::Jpeg {
                quality,
                full_chroma,
            },
        ));
    }
    if name == "lossless" {
        return Ok((name.to_string(), LinkCodec::Lossless));
    }
    if let Some(bps) = name.strip_prefix("x264:") {
        let bitrate_kbps: u32 = bps
            .parse()
            .map_err(|_| format!("bad bitrate in codec {name} (x264:<kbps>)"))?;
        return Ok((
            name.to_string(),
            LinkCodec::Hardware {
                encoder: "libx264".into(),
                bitrate_kbps,
                preset: 6,
            },
        ));
    }
    Err(format!(
        "unknown codec {name}; use jpegNN, jpegNN-444, lossless or x264:<kbps>"
    ))
}

/// The sender's own rule (`sender::adapt_enabled`): on unless `FERROUS_LINK_ADAPT=0`.
fn adapt_enabled() -> bool {
    std::env::var_os("FERROUS_LINK_ADAPT").is_none_or(|v| v != "0" && !v.is_empty())
}

fn print_help() {
    println!(
        "Ferrous Link throughput benchmark over loopback.

Usage:
  link_bench [--quality N[,N...]] [--codecs jpeg85,jpeg85-444] [--content photo|text|noise|both|all] [--adapt 0|1] [--secs S] [--size WxH] [--fps F] [--pin PIN] [--dry-run]
  link_bench ... [--throttle KBPS [--throttle-after S] [--throttle-for S]]
  link_bench <codec> [secs] [WxH] [fps] [pin]

Codecs: jpegNN (e.g. jpeg92, jpeg85-444), lossless, x264:<kbps>.
        With --quality or --codecs, the positional form starts at [secs].

Content: noise (default, the historical worst case), photo (smooth gradients, hard edges, window
         texture and sensor grain), text (red/blue glyphs on white, saturated gradient, 1-pixel
         colour checker), both (photo+noise), all (photo+noise+text), or a comma list.

Quality decision (AUDIT-LINK-FULL Phase-0 \"S\", product default q92 vs measured q85):
  link_bench --quality 92,85,75 --content both --secs 30 --size 1920x1080 --fps 60

4:4:4 vs 4:2:0 (luma metrics cannot see chroma; compare Cb/Cr PSNR on the text row):
  link_bench --codecs jpeg85,jpeg85-444 --content photo,text --secs 30 --size 1920x1080 --fps 60

Adaptive controller under real congestion (local token-bucket proxy):
  link_bench --quality 92 --content photo --secs 70 --throttle 45000 --throttle-after 10 --throttle-for 30

Rows print: quality, quality_target, quality_floor, quality down/up steps (so an adaptive step
is visible), estimate_kbps, wire_kbps, write_stall_ms, bytes per picture, CPU (percent of one
core; sender encode + receiver decode + proxy in this process), luma PSNR, luma SSIM (8x8
non-overlapping box window), Cb/Cr PSNR (BT.601 full range), and hand-off p50/p95.
A step earns its bytes only if the photo row gains >=0.5 dB or >=0.002 SSIM; <35 dB or <0.98 SSIM is
visibly short. That threshold is a judgement call, not a measurement.
adapt=on/off labels each row; FERROUS_LINK_ADAPT=0 is the switch --adapt writes.
No GPU is needed for the JPEG/lossless rows; x264 rows need FFmpeg. --help/--dry-run start nothing."
    );
}
