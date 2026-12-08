//! **Where the q92 CPU actually goes**, per picture, at 1080p60.
//!
//! ```text
//! cargo run -p ferrous-link --example codec_stages
//! ```
//!
//! `link_bench` measures that q92 costs about a third more process CPU than q85 (167.8 % vs
//! 127.5 % of one core, loopback, 1080p60) but not *which stage* spends it. This example times each
//! stage of one picture on this thread, prints µs per picture, and gives each stage's share of the
//! q92−q85 difference — for both of `link_bench`'s content modes:
//!
//! * **photo** — smooth gradients, hard edges, window texture, low grain: the row the product
//!   decision uses;
//! * **noise** — per-pixel noise, the deliberate worst case (and `link_bench`'s default), where every
//!   block carries many non-zero coefficients and quality costs the most.
//!
//! The stages are the product's own code, not a model of it:
//!
//! | row | what it runs |
//! |---|---|
//! | `encode` | `JpegEncoder::encode` — libjpeg-turbo compressing BGRA straight to 4:2:0 (colour conversion and subsampling happen *inside* this number) plus the 16-byte header and a copy of the JPEG into a new `Vec` |
//! | `frame copy` | `protocol::frame(VIDEO, payload)` — the sender's second full copy |
//! | `record send: copy+seal` | `MessageWriter::send` into a sink: the staging copy and the AEAD seal |
//! | `record send: + socket write` | the same into a **loopback socket** a peer thread drains — the row in the total, so a frame's write includes the syscall and the kernel's copy (buffers pinned for the measurement only, so the write never waits) |
//! | `record recv` | the reader's framing into a reused buffer plus `Cipher::open` in place — a four-line mirror of `receiver::FrameReader::next`, which is private and tied to the session's deadline handling. Read from memory, so the row is the reader's cost and not a peer thread's |
//! | `decode` | `JpegDecoder::decode` — libjpeg-turbo 4:2:0→BGRA (chroma upsampling and colour conversion inside) plus the header parse, the frame pool and the `Arc` wrap |
//! | `consumer` | `LinkReceiver::latest_frame()` on a live 1080p60 link, one call per 60 Hz tick with a new picture due — the product's code, not a model |
//!
//! Every number is **one thread's wall clock**, which is CPU time modulo preemption; the box also
//! runs other work, so each row is the best of several passes, the table prints the worst
//! pass-to-pass spread it saw, and the q92 and q85 value of a row are always measured **back to
//! back** so a slow minute cannot land on one quality only. What decides the *difference* is only
//! the stages that scale with the bitstream or the bytes; a fixed per-picture cost (the sender's
//! dispatcher, the orderer, the pinger) cancels out of the comparison.
//!
//! The last section measures the levers **next to the baseline they would replace, alternating with
//! it**, and prints `base -> lever (change)` per quality: 4:2:0 vs 4:4:4, a GPU-made YCbCr source,
//! the two encode paths a **scaled** link can take (`codec::scale` + BGRA encode vs
//! `encode_jfif_nv12` straight from the GPU's planes at the link size — see `jpeg_source` and
//! `plan_nv12_served` in the engine), decoding to NV12 planes (raw and through the real
//! `JpegDecoder::decode_nv12`, which has to interleave them), fast chroma upsampling, and
//! Huffman-table optimisation. **No product default is changed here**: it measures, the owner
//! decides.

use ferrous_core::cpu;
use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::codec::{self, JpegDecoder, JpegEncoder};
use ferrous_link::protocol::{self, kind, Cipher, MessageWriter};
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};
use std::io::Read;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const W: u32 = 1920;
const H: u32 = 1080;
/// Pictures timed per stage, in each of [`PASSES`] passes.
const N: u32 = 16;
/// Passes per row: the reported number is the fastest, i.e. the least contended.
const PASSES: u32 = 3;
/// The two qualities the owner's decision is between.
const QUALITIES: [u8; 2] = [92, 85];

// ---------------------------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Photo,
    Noise,
}

impl Content {
    fn name(self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Noise => "noise",
        }
    }
}

/// A handful of distinct pictures: the encoder must see motion, and the decoder a real bitstream
/// rather than the same frame sixteen times.
fn frames(content: Content, n: u32) -> Vec<VideoFrame> {
    (0..n)
        .map(|k| match content {
            Content::Photo => photo(k),
            Content::Noise => noise(k),
        })
        .collect()
}

/// Smooth sky and ground gradients, three buildings with hard edges and lit windows, low-amplitude
/// grain, and a slow horizontal drift. Written from `link_bench`'s description (its generators are
/// private to that example), so the two benches are comparable in kind, not row for row.
fn photo(k: u32) -> VideoFrame {
    let (wf, hf) = (W as f32, H as f32);
    let horizon = hf * 0.56;
    let drift = (k % 30) as f32 * 3.0;
    let mut d = vec![0u8; (W * H * 4) as usize];
    let mut grain = 0x2545_f491u32;
    for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as u32 % W) as f32, (i as u32 / W) as f32);
        grain ^= grain << 13;
        grain ^= grain >> 17;
        grain ^= grain << 5;
        let g = ((grain & 7) as f32) - 3.5;
        let (mut r, mut gg, mut b) = if y < horizon {
            let t = y / horizon;
            (
                60.0 + 90.0 * t,
                110.0 + 80.0 * t,
                190.0 - 40.0 * t + 4.0 * (x * 0.01).sin(),
            )
        } else {
            let t = (y - horizon) / (hf - horizon);
            (70.0 - 30.0 * t, 75.0 - 35.0 * t, 60.0 - 25.0 * t)
        };
        for (bx, bw, bh, bright) in [
            (0.06f32, 0.11f32, 0.30f32, 1.0f32),
            (0.21, 0.09, 0.22, 0.85),
            (0.33, 0.07, 0.38, 0.7),
        ] {
            let left = bx * wf + drift * bright;
            let right = left + bw * wf;
            let top = horizon - bh * hf;
            if x >= left && x < right && y >= top {
                let (u, v) = ((x - left) as u32, (y - top) as u32);
                let lit = (u / 14) % 3 == 1 && (v / 18) % 2 == 0;
                let s = if lit { 200.0 * bright } else { 34.0 * bright };
                r = s;
                gg = s * 0.94;
                b = s * 0.78;
            }
        }
        px.copy_from_slice(&[
            (b + g).clamp(0.0, 255.0) as u8,
            (gg + g).clamp(0.0, 255.0) as u8,
            (r + g).clamp(0.0, 255.0) as u8,
            255,
        ]);
    }
    VideoFrame::new(W, H, d)
}

/// Per-pixel noise plus a moving box: the historical worst case, where every 8×8 block carries many
/// non-zero coefficients at any quality.
fn noise(k: u32) -> VideoFrame {
    let mut seed = 0x1234_5678u32 ^ k.wrapping_mul(2_654_435_761);
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut d = vec![0u8; (W * H * 4) as usize];
    let (bx, bw) = ((k * 12) % (W - 200), 200u32);
    for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (i as u32) % W;
        let inside = x >= bx && x < bx + bw;
        let n = (rnd() & 0x3f) as u8;
        let base: u8 = if inside { 200 } else { 40 };
        px.copy_from_slice(&[
            base.saturating_add(n),
            (base / 2).saturating_add(n),
            (255 - base).saturating_add(n),
            255,
        ]);
    }
    VideoFrame::new(W, H, d)
}

// ---------------------------------------------------------------------------------------------
// Timing
// ---------------------------------------------------------------------------------------------

/// A stage's cost over the passes: the best (least contended) and the worst, so the table's noise
/// is visible rather than assumed.
#[derive(Clone, Copy)]
struct Timing {
    best: f64,
    worst: f64,
}

/// µs per call: [`PASSES`] passes over [`N`] calls, timing only.
fn per_call(n: u32, f: impl FnMut()) -> f64 {
    per_call_t(n, f).best
}

/// µs per call with the spread: [`PASSES`] passes over [`N`] calls. Contention and preemption only
/// ever add to a pass, so the minimum is the closest to the stage's own cost and the spread says how
/// noisy the box was while it ran.
fn per_call_t(n: u32, mut f: impl FnMut()) -> Timing {
    let mut best = f64::MAX;
    let mut worst = 0.0f64;
    for _ in 0..PASSES {
        let t = Instant::now();
        for _ in 0..n {
            f();
        }
        let us = t.elapsed().as_secs_f64() * 1e6 / f64::from(n);
        best = best.min(us);
        worst = worst.max(us);
    }
    Timing { best, worst }
}

/// One stage's cost per picture at the two qualities.
struct Row {
    label: &'static str,
    q: [Timing; 2],
}

impl Row {
    fn delta(&self) -> f64 {
        self.q[0].best - self.q[1].best
    }
}

// ---------------------------------------------------------------------------------------------
// The record layer, over a real socket
// ---------------------------------------------------------------------------------------------

/// The sending end: the far side drains as fast as it can, so a write measures the record layer
/// (copy + seal + syscall + kernel copy) and not the path's back-pressure.
struct Drain {
    tx: TcpStream,
    stop: Arc<AtomicBool>,
    peer: Option<JoinHandle<()>>,
}

impl Drain {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let stop = Arc::new(AtomicBool::new(false));
        let peer_stop = stop.clone();
        let peer = thread::spawn(move || {
            let (s, _) = listener.accept().expect("accept");
            // A big receive buffer on the far side: the writer must measure the copy, not a wait.
            let _ = socket2::SockRef::from(&s).set_recv_buffer_size(32 << 20);
            let mut s = s;
            let mut buf = vec![0u8; 1 << 16];
            while !peer_stop.load(Ordering::Relaxed) {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        let tx = TcpStream::connect(addr).expect("connect");
        protocol::tune_socket(&tx);
        // Pinned for the measurement only (the product leaves the buffers to the OS, L1): with room
        // for the whole record in flight, `write_all` returns after the kernel's copy instead of
        // waiting on the peer, so the row is CPU and not throughput.
        let _ = socket2::SockRef::from(&tx).set_send_buffer_size(32 << 20);
        Self {
            tx,
            stop,
            peer: Some(peer),
        }
    }

    fn writer(&self) -> TcpStream {
        self.tx.try_clone().expect("clone")
    }
}

impl Drop for Drain {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.tx.shutdown(Shutdown::Both);
        if let Some(p) = self.peer.take() {
            let _ = p.join();
        }
    }
}

/// `[u32 len][body]`.
fn record_bytes(body: &[u8]) -> Vec<u8> {
    let mut v = (body.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(body);
    v
}

/// `[u32 len][body]` into a buffer that is only ever grown — the product reader's framing.
fn read_record(r: &mut impl Read, body: &mut Vec<u8>) -> std::io::Result<()> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if body.len() < n {
        body.resize(n, 0);
    } else {
        body.truncate(n);
    }
    r.read_exact(body)
}

// ---------------------------------------------------------------------------------------------
// Stages
// ---------------------------------------------------------------------------------------------

fn image(frame: &VideoFrame) -> turbojpeg::Image<&[u8]> {
    turbojpeg::Image {
        pixels: frame.data.as_slice(),
        width: W as usize,
        pitch: W as usize * 4,
        height: H as usize,
        format: turbojpeg::PixelFormat::BGRA,
    }
}

/// libjpeg-turbo compressing BGRA straight to 4:2:0 into a reused buffer: exactly the call
/// `JpegEncoder` makes, without the header/payload assembly around it.
fn raw_compress(
    c: &mut turbojpeg::Compressor,
    frame: &VideoFrame,
    out: &mut Vec<u8>,
) -> turbojpeg::Result<usize> {
    let need = c.buf_len(W as usize, H as usize)?;
    if out.len() < need {
        out.resize(need, 0);
    }
    c.compress_to_slice(image(frame), out)
}

/// The wire form of `body`, repeated until the read side has something to read for every timed
/// call. `records` must be at least `N * PASSES`: the reader consumes the buffer exactly once, which
/// keeps a PIN stream's nonces in order (a wrap would repeat one and fail the tag).
fn wire_buffer(records: usize, mut one: impl FnMut() -> Vec<u8>) -> Vec<u8> {
    let mut wire = Vec::new();
    for _ in 0..records {
        wire.extend_from_slice(&one());
    }
    wire
}

/// One row: the same stage at q92 and q85, back to back.
fn both<F>(rows: &mut Vec<Row>, label: &'static str, mut f: F)
where
    F: FnMut(usize) -> Timing,
{
    let q = [f(0), f(1)];
    rows.push(Row { label, q });
}

/// Every stage's cost per picture, **both qualities interleaved per stage**: a shared box drifts, and
/// measuring q92 and q85 back to back is what keeps a slow minute from landing entirely on one of
/// them (which matters, because the table's point is their difference).
fn measure_both(pics: &[VideoFrame]) -> (Vec<Row>, [usize; 2]) {
    let mut rows: Vec<Row> = Vec::new();

    // Encode: libjpeg-turbo plus the wrapper's header/payload copy.
    let mut encoders = [
        JpegEncoder::new().expect("encoder"),
        JpegEncoder::new().expect("encoder"),
    ];
    let mut k = [0usize; 2];
    both(&mut rows, "encode (turbojpeg + payload)", |i| {
        per_call_t(N, || {
            let q = QUALITIES[i];
            std::hint::black_box(
                encoders[i]
                    .encode(&pics[k[i] % pics.len()], q, 0)
                    .expect("encode"),
            );
            k[i] += 1;
        })
    });
    let payloads = [
        encoders[0]
            .encode(&pics[0], QUALITIES[0], 0)
            .expect("encode"),
        encoders[1]
            .encode(&pics[0], QUALITIES[1], 0)
            .expect("encode"),
    ];
    let bytes = [payloads[0].len(), payloads[1].len()];
    let bodies = [
        protocol::frame(kind::VIDEO, &payloads[0]),
        protocol::frame(kind::VIDEO, &payloads[1]),
    ];

    // The sender's second full copy: `[kind][payload]`.
    both(&mut rows, "frame copy ([kind] + body)", |i| {
        per_call_t(N, || {
            std::hint::black_box(protocol::frame(kind::VIDEO, &payloads[i]));
        })
    });

    // The record layer's user space: staging copy + seal, into a sink (no syscall).
    both(&mut rows, "record send: copy+seal (sink)", |i| {
        let mut w = MessageWriter::new(std::io::sink());
        let mut cipher = Cipher::new(None, 1);
        per_call_t(N, || {
            w.send(&mut cipher, &bodies[i]).expect("send");
        })
    });

    // ...and the product's path: into a loopback socket a peer thread drains. The difference between
    // this and the sink is the transport's share (one syscall + one kernel copy).
    let drain = Drain::new();
    both(&mut rows, "record send: + socket write", |i| {
        let mut w = MessageWriter::new(drain.writer());
        let mut cipher = Cipher::new(None, 1);
        per_call_t(N, || {
            w.send(&mut cipher, &bodies[i]).expect("send");
        })
    });
    both(&mut rows, "record send: + PIN seal", |i| {
        let mut w = MessageWriter::new(drain.writer());
        let mut cipher = Cipher::new(Some([7u8; 32]), 1);
        per_call_t(N, || {
            w.send(&mut cipher, &bodies[i]).expect("send");
        })
    });

    // The receive record layer: framing into a reused buffer + in-place open, read from memory so
    // the row is the reader's own cost and not whatever a peer thread could feed it. (A socket read
    // adds one syscall and one kernel copy per record — the same as the send row pays.)
    for (pin, label) in [
        (false, "record recv: framed copy+open"),
        (true, "record recv: + PIN open"),
    ] {
        both(&mut rows, label, |i| {
            // One record per read, with the nonces in order when the link is sealed: the buffer is
            // consumed exactly once (N * PASSES reads), so no nonce repeats.
            let mut peer = Cipher::new(Some([7u8; 32]), 1);
            let wire = wire_buffer((N * PASSES) as usize, || {
                let body = &bodies[i];
                if pin {
                    record_bytes(&peer.seal(body.clone()).expect("seal"))
                } else {
                    record_bytes(body)
                }
            });
            let mut cursor = wire.as_slice();
            let mut buf = Vec::new();
            let mut cipher = if pin {
                Cipher::new(Some([7u8; 32]), 1)
            } else {
                Cipher::new(None, 1)
            };
            per_call_t(N, || {
                read_record(&mut cursor, &mut buf).expect("read");
                let sealed = std::mem::take(&mut buf);
                buf = cipher.open(sealed).expect("open");
            })
        });
    }

    // Decode: libjpeg-turbo plus the pool/Arc wrap around it.
    let jpegs = [
        codec::parse_header(&payloads[0])
            .expect("header")
            .3
            .to_vec(),
        codec::parse_header(&payloads[1])
            .expect("header")
            .3
            .to_vec(),
    ];
    let mut decoders = [
        JpegDecoder::new().expect("decoder"),
        JpegDecoder::new().expect("decoder"),
    ];
    both(&mut rows, "decode (turbojpeg + pool + Arc)", |i| {
        per_call_t(N, || {
            std::hint::black_box(decoders[i].decode(&jpegs[i], W, H).expect("decode"));
        })
    });

    (rows, bytes)
}

/// Both qualities, interleaved per stage, printed as one table.
fn attribution(content: Content) -> (Vec<Row>, [usize; 2]) {
    let pics = frames(content, 4);
    println!(
        "\n== {} content, {W}x{H} JPEG 4:2:0 (per picture, one thread) ==",
        content.name()
    );
    let (rows, bytes) = measure_both(&pics);
    println!(
        "  payload: q92 {:6.0} KB / q85 {:6.0} KB per picture",
        bytes[0] as f64 / 1024.0,
        bytes[1] as f64 / 1024.0
    );
    (rows, bytes)
}

/// Total of the rows that make up an **open** link (the configuration `link_bench`'s documented
/// q92-vs-q85 command uses); the PIN rows are reported next to it.
fn total_open(rows: &[Row], q: usize) -> f64 {
    rows.iter()
        .filter(|r| !r.label.contains("PIN"))
        .map(|r| r.q[q].best)
        .sum()
}

/// What the AEAD costs on top of the open-link record layer: `(PIN rows) − (open rows)`.
fn pin_add(rows: &[Row], q: usize) -> f64 {
    let pin = total_open_where(rows, q, true);
    let open = total_open_where(rows, q, false);
    pin - open
}

fn total_open_where(rows: &[Row], q: usize, pin: bool) -> f64 {
    rows.iter()
        .filter(|r| r.label.contains("PIN") == pin)
        .filter(|r| r.label.starts_with("record send") || r.label.starts_with("record recv"))
        .map(|r| r.q[q].best)
        .sum()
}

/// The smallest non-zero row: everything below it is noise on a shared box.
fn noise_floor(rows: &[Row]) -> f64 {
    rows.iter()
        .map(|r| r.q[0].best.abs().max(r.q[1].best.abs()))
        .fold(f64::MAX, f64::min)
}

fn print_table(rows: &[Row]) {
    let (t92, t85) = (total_open(rows, 0), total_open(rows, 1));
    let (p92, p85) = (pin_add(rows, 0), pin_add(rows, 1));
    println!(
        "\n  {:<32} {:>8} {:>8} {:>8} {:>7} {:>7}",
        "stage", "q92 us", "q85 us", "delta", "of Δ", "of q92"
    );
    println!("  {}", "-".repeat(76));
    let mut spread = 0.0f64;
    for r in rows.iter().filter(|r| !r.label.contains("PIN")) {
        println!(
            "  {:<32} {:>8.1} {:>8.1} {:>+8.1} {:>6.0}% {:>6.0}%",
            r.label,
            r.q[0].best,
            r.q[1].best,
            r.delta(),
            100.0 * r.delta() / (t92 - t85).max(1e-9),
            100.0 * r.q[0].best / t92.max(1e-9)
        );
        // Only the rows big enough for the spread to mean anything (a 3 us row is mostly timer).
        for t in &r.q {
            if t.best >= 100.0 {
                spread = spread.max(t.worst / t.best - 1.0);
            }
        }
    }
    println!("  {}", "-".repeat(76));
    println!(
        "  {:<32} {:>8.1} {:>8.1} {:>+8.1} {:>6.0}% {:>6.0}%",
        "attributed total (open link)",
        t92,
        t85,
        t92 - t85,
        100.0,
        100.0
    );
    println!(
        "  {:<32} {:>8.1} {:>8.1} {:>+8.1}",
        "  a PIN adds (seal + open)",
        p92,
        p85,
        p92 - p85
    );
    println!(
        "  worst pass-to-pass spread while this table ran: {:+.0}% (contention; rows under ~{:.0} us \
         are noise)",
        100.0 * spread,
        noise_floor(rows) * 3.0
    );
}

// ---------------------------------------------------------------------------------------------
// The consumer tick
// ---------------------------------------------------------------------------------------------

/// The 60 Hz consumer's real call: `LinkReceiver::latest_frame()`, which locks the timeline, takes
/// the picture whose due time has passed and hands it out. Measured on a live 1080p60 link, so the
/// row is the product's code rather than a model of it.
fn consumer_us() -> Option<f64> {
    let s = LinkSender::start(SenderConfig {
        name: "stages".into(),
        codec: LinkCodec::Jpeg {
            quality: 92,
            full_chroma: false,
        },
        width: W,
        height: H,
        fps: 60,
        port: 0,
        pin: String::new(),
        audio: false,
        ffmpeg: PathBuf::from("ffmpeg"),
        external_stream: false,
    })
    .ok()?;
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    let src = photo(0);
    let stop = Arc::new(AtomicBool::new(false));
    let pusher = {
        let stop = stop.clone();
        thread::spawn(move || {
            let mut next = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                s.push_frame(&src);
                next += Duration::from_millis(16);
                if let Some(d) = next.checked_duration_since(Instant::now()) {
                    thread::sleep(d);
                }
            }
        })
    };
    // Wait for a picture so most ticks find one (a tick with nothing to hand over is cheaper).
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut hits = 0u32;
    while Instant::now() < deadline {
        if r.latest_frame().is_some() {
            hits += 1;
            if hits > 30 {
                break;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    // One call per 60 Hz tick, with a fresh picture due each time: that is the path the consumer
    // actually takes (the back-to-back stale path is cheaper and would understate it). The timer's
    // own ~0.05 us is inside each sample.
    let mut total = 0.0f64;
    let mut calls = 0u32;
    let mut found = 0u32;
    for _ in 0..120 {
        let t = Instant::now();
        let got = r.latest_frame();
        total += t.elapsed().as_secs_f64() * 1e6;
        calls += 1;
        if got.is_some() {
            found += 1;
        }
        thread::sleep(Duration::from_micros(16_600));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = pusher.join();
    let per_tick = total / f64::from(calls);
    println!(
        "  latest_frame(): {per_tick:.2} us per 60 Hz tick ({found} of {calls} ticks returned a picture)"
    );
    Some(per_tick)
}

// ---------------------------------------------------------------------------------------------
// Levers
// ---------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------
// Levers
// ---------------------------------------------------------------------------------------------

/// A lever next to the baseline it replaces, **alternating**: the box is shared, so measuring them
/// back to back is what makes the ratio meaningful even when the minute it ran in was slow.
fn lever_row<F, G>(label: &str, note: &str, mut base: F, mut alt: G)
where
    F: FnMut(usize),
    G: FnMut(usize),
{
    let mut cells = [(0.0f64, 0.0f64); 2];
    for (i, cell) in cells.iter_mut().enumerate() {
        let (mut b, mut a) = (f64::MAX, f64::MAX);
        for _ in 0..PASSES {
            let t = Instant::now();
            for _ in 0..N {
                base(i);
            }
            b = b.min(t.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            let t = Instant::now();
            for _ in 0..N {
                alt(i);
            }
            a = a.min(t.elapsed().as_secs_f64() * 1e6 / f64::from(N));
        }
        *cell = (b, a);
    }
    println!(
        "  {:<38} {:>6.0}->{:>6.0} ({:>+4.0}%) {:>6.0}->{:>6.0} ({:>+4.0}%)  {}",
        label,
        cells[0].0,
        cells[0].1,
        100.0 * (cells[0].1 / cells[0].0 - 1.0),
        cells[1].0,
        cells[1].1,
        100.0 * (cells[1].1 / cells[1].0 - 1.0),
        note
    );
}

/// Three variants of one stage, alternating, so the shared box's drift lands on all of them: prints
/// `first -> second (change) -> third (change vs first)` per quality.
fn lever_row3<A, B, C>(label: &str, note: &str, mut first: A, mut second: B, mut third: C)
where
    A: FnMut(usize),
    B: FnMut(usize),
    C: FnMut(usize),
{
    let mut cells = [[0.0f64; 3]; 2];
    for (i, cell) in cells.iter_mut().enumerate() {
        let mut best = [f64::MAX; 3];
        for _ in 0..PASSES {
            let t = Instant::now();
            for _ in 0..N {
                first(i);
            }
            best[0] = best[0].min(t.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            let t = Instant::now();
            for _ in 0..N {
                second(i);
            }
            best[1] = best[1].min(t.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            let t = Instant::now();
            for _ in 0..N {
                third(i);
            }
            best[2] = best[2].min(t.elapsed().as_secs_f64() * 1e6 / f64::from(N));
        }
        *cell = best;
    }
    println!(
        "  {:<38} {:>6.0}->{:>6.0} ({:>+4.0}%)->{:>6.0} ({:>+4.0}%)  {:>6.0}->{:>6.0} ({:>+4.0}%)->{:>6.0} ({:>+4.0}%)  {}",
        label,
        cells[0][0],
        cells[0][1],
        100.0 * (cells[0][1] / cells[0][0] - 1.0),
        cells[0][2],
        100.0 * (cells[0][2] / cells[0][0] - 1.0),
        cells[1][0],
        cells[1][1],
        100.0 * (cells[1][1] / cells[1][0] - 1.0),
        cells[1][2],
        100.0 * (cells[1][2] / cells[1][0] - 1.0),
        note
    );
}

/// What each option costs per picture at both qualities, next to the baseline it would replace, with
/// its quality cost where there is one. `base -> lever (change)` is per quality.
fn levers(photo_pics: &[VideoFrame]) {
    let pics = photo_pics;
    println!("\n== levers (photo content, per picture, one thread) ==");
    println!(
        "  {:<38} {:^27} {:^27}",
        "option", "q92: base -> lever", "q85: base -> lever"
    );
    println!("  {}", "-".repeat(120));

    // Payloads, once per quality, for the decode comparisons.
    let mut enc = JpegEncoder::new().expect("encoder");
    let payloads: [Vec<u8>; 2] = [
        enc.encode(&pics[0], QUALITIES[0], 0).expect("encode"),
        enc.encode(&pics[0], QUALITIES[1], 0).expect("encode"),
    ];
    let jpegs: [Vec<u8>; 2] = [
        codec::parse_header(&payloads[0]).expect("h").3.to_vec(),
        codec::parse_header(&payloads[1]).expect("h").3.to_vec(),
    ];

    // 4:4:4: full-resolution chroma — more to convert, transform and code.
    {
        let mut base = [
            JpegEncoder::new().expect("encoder"),
            JpegEncoder::new().expect("encoder"),
        ];
        let mut alt = [
            JpegEncoder::with_chroma(true).expect("encoder"),
            JpegEncoder::with_chroma(true).expect("encoder"),
        ];
        let (mut c0, mut c1) = ([0usize; 2], [0usize; 2]);
        let mut size = [0usize; 2];
        for (i, q) in QUALITIES.iter().enumerate() {
            size[i] = alt[i].encode(&pics[0], *q, 0).expect("encode").len();
        }
        lever_row(
            "4:4:4 encode",
            &format!("+{}% bytes", 100 * size[0] / payloads[0].len() - 100),
            |i| {
                std::hint::black_box(
                    base[i]
                        .encode(&pics[c0[i] % pics.len()], QUALITIES[i], 0)
                        .expect("enc"),
                );
                c0[i] += 1;
            },
            |i| {
                std::hint::black_box(
                    alt[i]
                        .encode(&pics[c1[i] % pics.len()], QUALITIES[i], 0)
                        .expect("enc"),
                );
                c1[i] += 1;
            },
        );
    }

    // A GPU-made YCbCr source: the colour conversion and subsampling are not paid on the CPU.
    {
        let conv = ferrous_output::convert::Converter::new(
            (W, H),
            (W, H),
            ferrous_output::convert::YuvLayout::Nv12,
        );
        let mut nv12 = Vec::new();
        conv.convert(&pics[0].data, &mut nv12);
        let mut base = [
            JpegEncoder::new().expect("encoder"),
            JpegEncoder::new().expect("encoder"),
        ];
        let mut alt = [
            JpegEncoder::new().expect("encoder"),
            JpegEncoder::new().expect("encoder"),
        ];
        let (mut c0, mut c1) = ([0usize; 2], [0usize; 2]);
        let mut size = [0usize; 2];
        for (i, q) in QUALITIES.iter().enumerate() {
            size[i] = alt[i]
                .encode_jfif_nv12(W, H, &nv12, *q, 0)
                .expect("encode")
                .len();
        }
        lever_row(
            "encode from NV12 (GPU YCbCr)",
            &format!("-{}% bytes", 100 - 100 * size[0] / payloads[0].len()),
            |i| {
                std::hint::black_box(
                    base[i]
                        .encode(&pics[c0[i] % pics.len()], QUALITIES[i], 0)
                        .expect("enc"),
                );
                c0[i] += 1;
            },
            |i| {
                std::hint::black_box(
                    alt[i]
                        .encode_jfif_nv12(W, H, &nv12, QUALITIES[i], 0)
                        .expect("enc"),
                );
                c1[i] += 1;
            },
        );
    }

    // Decode to YUV instead of BGRA: no colour conversion, no chroma upsampling. Only a GPU
    // compositor can consume NV12; a CPU compositor needs BGRA.
    // The decoder's NV12 output, decomposed: BGRA (the baseline), the raw libjpeg-turbo YUV decode
    // (the prize — no chroma upsampling, no colour conversion), and the real `JpegDecoder::decode_nv12`,
    // which also has to copy the luma and interleave the chroma because the crate only exposes the
    // *planar* I420 layout (NV12 is the interleaved one the frame type and the GPU want).
    {
        let mut bgra_dec = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut yuv_dec = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut real = [
            JpegDecoder::new().expect("decoder"),
            JpegDecoder::new().expect("decoder"),
        ];
        let mut bgra = vec![0u8; (W * H * 4) as usize];
        let mut yuv = vec![0u8; (W * H * 3 / 2) as usize];
        lever_row3(
            "decode: BGRA -> I420 -> NV12",
            "the last gap is the interleave the planar API forces",
            |i| {
                bgra_dec[i]
                    .decompress(
                        &jpegs[i],
                        turbojpeg::Image {
                            pixels: bgra.as_mut_slice(),
                            width: W as usize,
                            pitch: W as usize * 4,
                            height: H as usize,
                            format: turbojpeg::PixelFormat::BGRA,
                        },
                    )
                    .expect("dec");
            },
            |i| {
                yuv_dec[i]
                    .decompress_to_yuv(
                        &jpegs[i],
                        turbojpeg::YuvImage {
                            pixels: yuv.as_mut_slice(),
                            width: W as usize,
                            align: 1,
                            height: H as usize,
                            subsamp: turbojpeg::Subsamp::Sub2x2,
                        },
                    )
                    .expect("dec");
            },
            |i| {
                let f = real[i].decode_nv12(&jpegs[i], W, H).expect("nv12");
                assert!(f.nv12_jfif && f.data.is_empty(), "planes, not BGRA");
            },
        );

        // What a consumer that cannot take the planes pays: the CPU BT.709 conversion. (It is also the
        // wrong matrix for JFIF planes — the reason the option is GPU-consumer-only.)
        let planes = real[0].decode_nv12(&jpegs[0], W, H).expect("nv12");
        let planes = planes.src_nv12.expect("planes");
        let convert = per_call(N, || {
            codec::nv12_to_bgra(&planes, W as usize, H as usize, &mut bgra);
        });
        println!(
            "  {:<38} {:>6.0} us           {:>6.0} us             a BGRA consumer's conversion",
            "nv12_to_bgra (CPU)", convert, convert
        );
    }

    // Fast chroma upsampling: libjpeg-turbo's cheaper upsampler, with its quality cost measured.
    {
        let mut base = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut alt = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut q_db = [0.0f64; 2];
        for (i, d) in alt.iter_mut().enumerate() {
            d.set_fast_upsample(true).expect("fast upsample");
            let accurate = decode_bgra(&jpegs[i], false);
            let fast = decode_bgra(&jpegs[i], true);
            q_db[i] = psnr(&fast, &accurate);
        }
        let mut bgra_a = vec![0u8; (W * H * 4) as usize];
        let mut bgra_b = vec![0u8; (W * H * 4) as usize];
        lever_row(
            "decode, fast chroma upsampling",
            &format!(
                "quality -{:.2} dB / -{:.2} dB vs accurate",
                q_db[0], q_db[1]
            ),
            |i| {
                base[i]
                    .decompress(
                        &jpegs[i],
                        turbojpeg::Image {
                            pixels: bgra_a.as_mut_slice(),
                            width: W as usize,
                            pitch: W as usize * 4,
                            height: H as usize,
                            format: turbojpeg::PixelFormat::BGRA,
                        },
                    )
                    .expect("dec");
            },
            |i| {
                alt[i]
                    .decompress(
                        &jpegs[i],
                        turbojpeg::Image {
                            pixels: bgra_b.as_mut_slice(),
                            width: W as usize,
                            pitch: W as usize * 4,
                            height: H as usize,
                            format: turbojpeg::PixelFormat::BGRA,
                        },
                    )
                    .expect("dec");
            },
        );
    }

    // Huffman-table optimisation: a slower encode for a smaller stream, which the receiver and the
    // wire then pay less for. Compared against the same raw compress, so the two differ only in the
    // entropy table (neither includes the payload copy).
    {
        let mut base = [
            turbojpeg::Compressor::new().expect("compressor"),
            turbojpeg::Compressor::new().expect("compressor"),
        ];
        let mut alt = [
            turbojpeg::Compressor::new().expect("compressor"),
            turbojpeg::Compressor::new().expect("compressor"),
        ];
        for (i, c) in base.iter_mut().enumerate() {
            c.set_subsamp(turbojpeg::Subsamp::Sub2x2).expect("s");
            c.set_quality(i32::from(QUALITIES[i])).expect("q");
        }
        for (i, c) in alt.iter_mut().enumerate() {
            c.set_subsamp(turbojpeg::Subsamp::Sub2x2).expect("s");
            c.set_quality(i32::from(QUALITIES[i])).expect("q");
            c.set_optimize(true).expect("opt");
        }
        let mut scratch_a = Vec::new();
        let mut scratch_b = Vec::new();
        let mut size = [0usize; 2];
        for i in 0..2 {
            size[i] = raw_compress(&mut alt[i], &pics[0], &mut scratch_a).expect("compress");
        }
        let (mut c0, mut c1) = ([0usize; 2], [0usize; 2]);
        lever_row(
            "encode, optimized Huffman tables",
            &format!(
                "-{}% bytes (compress only)",
                100 - 100 * size[0] / payloads[0].len()
            ),
            |i| {
                raw_compress(&mut base[i], &pics[c0[i] % pics.len()], &mut scratch_b)
                    .expect("compress");
                c0[i] += 1;
            },
            |i| {
                raw_compress(&mut alt[i], &pics[c1[i] % pics.len()], &mut scratch_a)
                    .expect("compress");
                c1[i] += 1;
            },
        );

        // ...and what the receiver pays to decode that smaller stream.
        let mut base_dec = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut alt_dec = [
            turbojpeg::Decompressor::new().expect("decoder"),
            turbojpeg::Decompressor::new().expect("decoder"),
        ];
        let mut opt_jpegs: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        for i in 0..2 {
            let n = raw_compress(&mut alt[i], &pics[0], &mut scratch_a).expect("compress");
            opt_jpegs[i] = scratch_a[..n].to_vec();
        }
        let mut bgra_a = vec![0u8; (W * H * 4) as usize];
        let mut bgra_b = vec![0u8; (W * H * 4) as usize];
        lever_row(
            "decode of an optimized stream",
            "smaller stream, same quality",
            |i| {
                base_dec[i]
                    .decompress(
                        &jpegs[i],
                        turbojpeg::Image {
                            pixels: bgra_a.as_mut_slice(),
                            width: W as usize,
                            pitch: W as usize * 4,
                            height: H as usize,
                            format: turbojpeg::PixelFormat::BGRA,
                        },
                    )
                    .expect("dec");
            },
            |i| {
                alt_dec[i]
                    .decompress(
                        &opt_jpegs[i],
                        turbojpeg::Image {
                            pixels: bgra_b.as_mut_slice(),
                            width: W as usize,
                            pitch: W as usize * 4,
                            height: H as usize,
                            format: turbojpeg::PixelFormat::BGRA,
                        },
                    )
                    .expect("dec");
            },
        );
    }

    // The two product paths for a **scaled** link (L3), end to end as the sender runs them:
    //   `jpeg_source` → `Bgra`  → `codec::scale(&f, w, h)` then `JpegEncoder::encode`
    //   `jpeg_source` → `GpuYuv` → `JpegEncoder::encode_jfif_nv12` (no scale, no colour conversion)
    // The first is what runs whenever the engine's NV12 plan is `Canvas`/`Off` (a canvas-size output,
    // two link sizes, mixed chroma, no GPU pass, `FERROUS_NV12_FUSE=0`); the second when the plan is
    // `Scaled`, i.e. the Link's size is the only NV12 size anyone needs.
    {
        let canvas = scaled_source();
        let mut base = [
            JpegEncoder::new().expect("encoder"),
            JpegEncoder::new().expect("encoder"),
        ];
        let mut alt = [
            JpegEncoder::new().expect("encoder"),
            JpegEncoder::new().expect("encoder"),
        ];
        let mut c0 = 0usize;
        let conv = ferrous_output::convert::Converter::new(
            (W, H),
            (W, H),
            ferrous_output::convert::YuvLayout::Nv12,
        );
        let mut nv12 = Vec::new();
        conv.convert(&photo_pics[0].data, &mut nv12);
        // The GPU's planes of the *link* size, which is what `Nv12Plan::Scaled` produces.
        lever_row(
            "scaled link: BGRA canvas vs GPU YCbCr",
            "canvas 2560x1440 -> link 1920x1080",
            |i| {
                let f = codec::scale(&canvas, W, H);
                std::hint::black_box(base[i].encode(&f, QUALITIES[i], 0).expect("scale + encode"));
                c0 += 1;
            },
            |i| {
                std::hint::black_box(
                    alt[i]
                        .encode_jfif_nv12(W, H, &nv12, QUALITIES[i], 0)
                        .expect("encode"),
                );
            },
        );
        let _ = c0;
    }

    // Threads and batch size do not change CPU seconds: they trade latency for parallelism.
    println!(
        "  {:<38} {:<27}  parallel workers and batch depth change latency, not CPU",
        "sender's JPEG workers",
        cpu::software_worker_count(16)
    );
}
fn decode_bgra(jpeg: &[u8], fast: bool) -> Vec<u8> {
    let mut d = turbojpeg::Decompressor::new().expect("decoder");
    if fast {
        d.set_fast_upsample(true).expect("fast upsample");
    }
    let mut out = vec![0u8; (W * H * 4) as usize];
    d.decompress(
        jpeg,
        turbojpeg::Image {
            pixels: out.as_mut_slice(),
            width: W as usize,
            pitch: W as usize * 4,
            height: H as usize,
            format: turbojpeg::PixelFormat::BGRA,
        },
    )
    .expect("decompress");
    out
}

/// Luma PSNR (dB) between two BGRA pictures, so a decode setting's quality cost is visible.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut sq = 0.0f64;
    let mut n = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        let ya = 0.299 * f64::from(pa[2]) + 0.587 * f64::from(pa[1]) + 0.114 * f64::from(pa[0]);
        let yb = 0.299 * f64::from(pb[2]) + 0.587 * f64::from(pb[1]) + 0.114 * f64::from(pb[0]);
        sq += (ya - yb) * (ya - yb);
        n += 1;
    }
    let mse = sq / n as f64;
    10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10()
}

/// A 1440p frame for the scale row.
fn scaled_source() -> VideoFrame {
    let mut d = vec![0u8; (2560 * 1440 * 4) as usize];
    for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px.copy_from_slice(&[(i as u32 % 2560) as u8, (i as u32 / 2560) as u8, 128, 255]);
    }
    VideoFrame::new(2560, 1440, d)
}

fn main() {
    println!(
        "codec_stages: {W}x{H}, {N} pictures per pass, best of {PASSES} passes.\n\
         Times are one thread's wall clock = CPU time modulo preemption, so they are upper bounds."
    );
    let mut tables = Vec::new();
    for content in [Content::Photo, Content::Noise] {
        let (rows, _bytes) = attribution(content);
        print_table(&rows);
        tables.push((content, rows));
    }

    println!("\n== consumer (live 1080p60 link) ==");
    let consumer = consumer_us();

    println!("\n== the q92 - q85 difference, and what would save it ==");
    for (content, rows) in &tables {
        let delta = total_open(rows, 0) - total_open(rows, 1);
        let mut by_stage: Vec<&Row> = rows.iter().filter(|r| !r.label.contains("PIN")).collect();
        by_stage.sort_by(|a, b| b.delta().partial_cmp(&a.delta()).expect("finite"));
        let top = by_stage.first().expect("a row");
        println!(
            "  {:<6} +{delta:5.0} us/picture = +{:.1}% of a core at 60 fps; largest stage: {} ({:.0}%)",
            content.name(),
            delta * 60.0 / 10_000.0,
            top.label,
            100.0 * top.delta() / delta.max(1e-9)
        );
    }
    println!(
        "  reference (link_bench, 1080p60 loopback): +40.3 points of a core = +6 720 us/picture.\n  \
         Fixed per-picture work (dispatcher, orderer, presenter, pinger) cancels in the difference;\n  \
         each share above is that stage's maximum possible saving."
    );
    if let Some(us) = consumer {
        println!(
            "  consumer: {us:.2} us of the 16 667 us a 60 Hz tick has = {:.3}% of a core",
            100.0 * us / 16_667.0
        );
    }

    levers(&frames(Content::Photo, 4));
    println!("\nNo product default was changed: this run only measures.");
}
