//! L3's measurement harness: the compositor's NV12 for a Link, against the BGRA fallback.
//!
//! ```text
//! cargo run --release -p ferrous-link --example link_gpu_bench -- pixels 420
//! cargo run --release -p ferrous-link --example link_gpu_bench -- pixels 444
//! cargo run --release -p ferrous-link --example link_gpu_bench -- bench gpu  420 10
//! cargo run --release -p ferrous-link --example link_gpu_bench -- bench bgra 420 10
//! ```
//!
//! `pixels` composes 1920x1080 once, makes a 1280x720 JPEG from the GPU's YCbCr and another from
//! the BGRA picture the fallback uses (CPU box scale + turbojpeg), decodes both and prints PSNR/SSIM
//! plus the colour check. `bench` pushes 60 fps through a real [`LinkSender`] for N seconds with the
//! chosen path and prints the sender's counters (measure process CPU around it).
//!
//! No app, no window: the renderer draws offscreen. Run it with the GPU free.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{LinkCodec, Transform, VideoFrame};
use ferrous_link::codec::{JpegDecoder, JpegEncoder};
use ferrous_link::sender::{LinkSender, SenderConfig};
use ferrous_render::{Layer, Renderer};

fn canvas_frames(w: u32, h: u32, count: usize) -> Vec<VideoFrame> {
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let mut px = vec![0u8; (w * h * 4) as usize];
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = ((i as u32) % w, (i as u32) / w);
            // A gradient background, coloured 24-px blocks (chroma the 4:2:0 pass must average),
            // and thin white rules (detail a wrong scale blurs). Sharp *isolated* edges rather than
            // a 2-px checker, so a different scaler's phase does not dominate the comparison.
            let bg = [
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                (((x + y) * 127 / (w + h)) + 64) as u8,
            ];
            let block = ((x / 24 + y / 24 + k as u32) % 3) as u8;
            let c = if x % 96 < 4 || y % 96 < 2 {
                [235u8, 235, 235, 255]
            } else if (x / 24 + y / 24) % 5 == 0 {
                [[220u8, 30, 40, 255], [30, 200, 60, 255], [40, 60, 230, 255]][block as usize]
            } else {
                [bg[0], bg[1], bg[2], 255]
            };
            p.copy_from_slice(&c);
        }
        out.push(VideoFrame::new(w, h, px));
    }
    out
}

/// Lanczos-3 downscale of a BGRA picture, as the quality reference (the same kernel the renderer's
/// tests use). Slow and off the hot path: the harness only.
fn lanczos_scale(src: &VideoFrame, w: u32, h: u32) -> VideoFrame {
    let radius = 3i32;
    let weight = |x: f32| {
        if x.abs() < 1e-5 {
            1.0
        } else if x.abs() >= 3.0 {
            0.0
        } else {
            let px = std::f32::consts::PI * x;
            3.0 * px.sin() * (px / 3.0).sin() / (px * px)
        }
    };
    let texel = |x: i32, y: i32, c: usize| -> f32 {
        let x = x.clamp(0, src.width as i32 - 1) as usize;
        let y = y.clamp(0, src.height as i32 - 1) as usize;
        src.data[(y * src.width as usize + x) * 4 + c] as f32
    };
    let mut out = vec![0u8; (w * h * 4) as usize];
    for oy in 0..h {
        for ox in 0..w {
            let pos = (
                (ox as f32 + 0.5) / w as f32 * src.width as f32 - 0.5,
                (oy as f32 + 0.5) / h as f32 * src.height as f32 - 0.5,
            );
            let base = (pos.0.floor(), pos.1.floor());
            let f = (pos.0 - base.0, pos.1 - base.1);
            let mut acc = [0.0f32; 4];
            let mut wsum = 0.0f32;
            for j in -radius..=radius {
                let wy = weight(j as f32 - f.1);
                for k in -radius..=radius {
                    let ww = wy * weight(k as f32 - f.0);
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += texel(base.0 as i32 + k, base.1 as i32 + j, c) * ww;
                    }
                    wsum += ww;
                }
            }
            let wsum = wsum.max(1e-5);
            let i = ((oy * w + ox) * 4) as usize;
            for c in 0..3 {
                out[i + c] = (acc[c] / wsum).round().clamp(0.0, 255.0) as u8;
            }
            out[i + 3] = 255;
        }
    }
    VideoFrame::new(w, h, out)
}

/// JFIF (BT.601 full range) YCbCr → BGRA, the inverse of the pass, for comparing the planes with
/// the CPU's BGRA picture before JPEG is involved.
fn planes_bgra(nv12: &[u8], w: u32, h: u32, full_chroma: bool) -> VideoFrame {
    let (w, h) = (w as usize, h as usize);
    let n = w * h;
    let (y_plane, uv) = nv12.split_at(n);
    let mut out = vec![0u8; n * 4];
    for i in 0..n {
        let (x, y) = (i % w, i / w);
        let ci = if full_chroma {
            i * 2
        } else {
            ((y / 2) * (w / 2) + x / 2) * 2
        };
        let cb = uv[ci] as f32 - 128.0;
        let cr = uv[ci + 1] as f32 - 128.0;
        let yy = y_plane[i] as f32;
        let r = yy + 1.402 * cr;
        let g = yy - 0.344_136 * cb - 0.714_136 * cr;
        let b = yy + 1.772 * cb;
        out[i * 4] = b.round().clamp(0.0, 255.0) as u8;
        out[i * 4 + 1] = g.round().clamp(0.0, 255.0) as u8;
        out[i * 4 + 2] = r.round().clamp(0.0, 255.0) as u8;
        out[i * 4 + 3] = 255;
    }
    VideoFrame::new(w as u32, h as u32, out)
}

fn renderer_with(
    cw: u32,
    ch: u32,
    size: (u32, u32),
    full_chroma: bool,
    filter: Option<ferrous_core::ScaleFilter>,
) -> Option<Renderer> {
    let (mut r, err) = Renderer::new(cw, ch, true);
    if !r.is_gpu() {
        eprintln!("no GPU renderer ({err:?}); this harness needs one");
        return None;
    }
    r.set_nv12(true);
    r.set_bgra(true);
    r.set_nv12_jfif(true);
    r.set_nv12_chroma(full_chroma);
    r.set_nv12_size(Some(size));
    if let Some(f) = filter {
        r.set_nv12_filter(f);
    }
    Some(r)
}

fn psnr_ssim(a: &VideoFrame, b: &VideoFrame) -> (f64, f64) {
    let mut sq = 0.0f64;
    let mut ya = Vec::with_capacity((a.width * a.height) as usize);
    let mut yb = Vec::with_capacity((b.width * b.height) as usize);
    for (pa, pb) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0)
    {
        for c in 0..3 {
            let d = pa[c] as f64 - pb[c] as f64;
            sq += d * d;
        }
        let luma = |p: &[u8]| 0.299 * p[2] as f64 + 0.587 * p[1] as f64 + 0.114 * p[0] as f64;
        ya.push(luma(pa));
        yb.push(luma(pb));
    }
    let mse = sq / (a.data.len() / 4 * 3) as f64;
    let psnr = 10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10();
    let n = ya.len() as f64;
    let (ma, mb) = (ya.iter().sum::<f64>() / n, yb.iter().sum::<f64>() / n);
    let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
    for (x, y) in ya.iter().zip(&yb) {
        let (dx, dy) = (x - ma, y - mb);
        va += dx * dx;
        vb += dy * dy;
        cov += dx * dy;
    }
    let (va, vb, cov) = (va / n, vb / n, cov / n);
    let c1 = (0.01 * 255.0f64).powi(2);
    let c2 = (0.03 * 255.0f64).powi(2);
    let ssim =
        ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2));
    (psnr, ssim)
}

fn pixels(
    full_chroma: bool,
    cw: u32,
    ch: u32,
    size: (u32, u32),
    filter: Option<ferrous_core::ScaleFilter>,
) -> i32 {
    let Some(mut r) = renderer_with(cw, ch, size, full_chroma, filter) else {
        return 2;
    };
    let src = canvas_frames(cw, ch, 1).remove(0);
    let f = r.compose(&[Layer {
        frame: &src,
        transform: Transform::default(),
        filters: &[],
    }]);
    let Some(nv12) = f.nv12.as_ref() else {
        eprintln!("the renderer returned no NV12");
        return 2;
    };
    let n = (size.0 * size.1) as usize;
    let want = if full_chroma { n * 3 } else { n * 3 / 2 };
    println!(
        "frame {}x{}, NV12 {} bytes ({}x{} planes, {})",
        f.width,
        f.height,
        nv12.len(),
        size.0,
        size.1,
        if full_chroma { "4:4:4" } else { "4:2:0" }
    );
    if nv12.len() != want {
        eprintln!("NV12 length {} != {want}", nv12.len());
        return 1;
    }

    let mut gpu_enc = JpegEncoder::new().expect("encoder");
    let gpu_jpeg = if full_chroma {
        gpu_enc.encode_jfif_i444(size.0, size.1, nv12, 85, 1)
    } else {
        gpu_enc.encode_jfif_nv12(size.0, size.1, nv12, 85, 1)
    }
    .expect("gpu jpeg");
    let mut cpu_enc = JpegEncoder::with_chroma(full_chroma).expect("encoder");
    let cpu_jpeg = cpu_enc
        .encode(&ferrous_link::codec::scale(&f, size.0, size.1), 85, 2)
        .expect("cpu jpeg");

    let mut dec = JpegDecoder::new().expect("decoder");
    let a = dec
        .decode(&gpu_jpeg[16..], size.0, size.1)
        .expect("decode gpu");
    let b = dec
        .decode(&cpu_jpeg[16..], size.0, size.1)
        .expect("decode cpu");
    let (psnr, ssim) = psnr_ssim(&a, &b);
    // Before JPEG: how far the GPU's planes are from the CPU-scaled BGRA picture the fallback
    // encodes (conversion + scaler only).
    let planes = planes_bgra(nv12, size.0, size.1, full_chroma);
    let cpu_scaled = ferrous_link::codec::scale(&f, size.0, size.1);
    let (plane_psnr, plane_ssim) = psnr_ssim(&planes, &cpu_scaled);
    // Which decoded picture is closer to a high-quality (Lanczos-3) downscale? "Different from
    // the CPU path" is not a quality answer; this is.
    let reference = lanczos_scale(&src, size.0, size.1);
    let (gpu_q, gpu_qs) = psnr_ssim(&a, &reference);
    let (cpu_q, cpu_qs) = psnr_ssim(&b, &reference);
    // Colour check on the same pixel of both: no range/matrix shift.
    let mid = ((size.1 / 2 * size.0 + size.0 / 2) * 4) as usize;
    let (pa, pb) = (&a.data[mid..mid + 4], &b.data[mid..mid + 4]);
    println!(
        "planes vs CPU-scaled BGRA: PSNR {plane_psnr:.2} dB, SSIM {plane_ssim:.5}; \
         decoded JPEGs: {} bytes vs {} bytes, PSNR {psnr:.2} dB, SSIM {ssim:.5}; \
         vs Lanczos-3 reference: GPU {gpu_q:.2} dB / {gpu_qs:.5}, CPU {cpu_q:.2} dB / {cpu_qs:.5}; \
         centre pixel GPU {pa:?} CPU {pb:?}",
        gpu_jpeg.len(),
        cpu_jpeg.len()
    );
    if psnr < 30.0 || ssim < 0.99 {
        eprintln!("the GPU path is visibly different; stopping as the brief requires");
        return 1;
    }
    0
}

fn bench(path: &str, full_chroma: bool, cw: u32, ch: u32, size: (u32, u32), secs: u64) -> i32 {
    let Some(mut r) = renderer_with(cw, ch, size, full_chroma, None) else {
        return 2;
    };
    if path == "bgra" {
        // How the fallback sees the frame: a full BGRA picture, no NV12 (the sender then scales and
        // converts on the CPU).
        r.set_nv12(false);
        r.set_nv12_size(None);
        r.set_bgra(true);
    } else {
        // The shipping GPU shape: only NV12, no full-size BGRA read-back.
        r.set_bgra(false);
    }
    let frames = canvas_frames(cw, ch, 8);
    // Warm the compositor/NV12 pass before counting.
    for f in frames.iter().take(4) {
        let _ = r.compose(&[Layer {
            frame: f,
            transform: Transform::default(),
            filters: &[],
        }]);
    }
    // `push_frame` is a no-op with no receiver (it must not encode for nobody), so attach one on
    // loopback. Its decode cost is identical in both runs; the sender's is the difference measured.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("probe port");
        l.local_addr().expect("addr").port()
    };
    let sender = LinkSender::start(SenderConfig {
        name: "l3-bench".into(),
        codec: LinkCodec::Jpeg {
            quality: 85,
            full_chroma,
        },
        width: size.0,
        height: size.1,
        fps: 60,
        port,
        pin: String::new(),
        audio: false,
        ffmpeg: Default::default(),
        external_stream: false,
    })
    .expect("sender");
    let _rx = ferrous_link::LinkReceiver::start(
        &format!("127.0.0.1:{port}"),
        "",
        ferrous_encode::ffmpeg::locate(""),
        None,
    );
    let wait = Instant::now();
    while sender
        .stats
        .clients
        .load(std::sync::atomic::Ordering::Relaxed)
        == 0
        && wait.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    if sender
        .stats
        .clients
        .load(std::sync::atomic::Ordering::Relaxed)
        == 0
    {
        eprintln!("no receiver connected");
        return 2;
    }
    let stats: Arc<_> = sender.stats.clone();
    let start = Instant::now();
    let mut pushed = 0u64;
    while start.elapsed() < Duration::from_secs(secs) {
        let f = r.compose(&[Layer {
            frame: &frames[(pushed as usize) % frames.len()],
            transform: Transform::default(),
            filters: &[],
        }]);
        sender.push_frame(&f);
        pushed += 1;
        let due = start + Duration::from_secs_f64(pushed as f64 / 60.0);
        if let Some(w) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(w);
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    let from_yuv = stats
        .frames_from_gpu_yuv
        .load(std::sync::atomic::Ordering::Relaxed);
    let from_bgra = stats
        .frames_from_bgra
        .load(std::sync::atomic::Ordering::Relaxed);
    let sent = stats.frames_sent.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "{path} {} {}x{}: pushed {pushed}, sent {sent}, frames_from_gpu_yuv {from_yuv}, \
         frames_from_bgra {from_bgra}, {:.1} kbps",
        if full_chroma { "444" } else { "420" },
        size.0,
        size.1,
        stats.kbps.load(std::sync::atomic::Ordering::Relaxed),
    );
    if path == "gpu" && (from_yuv == 0 || from_bgra != 0) {
        eprintln!("the GPU path was not taken (from_gpu_yuv {from_yuv}, from_bgra {from_bgra})");
        return 1;
    }
    if path == "bgra" && from_yuv != 0 {
        eprintln!("the fallback reported a GPU YCbCr frame");
        return 1;
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("pixels");
    let chroma = args.get(1).map(String::as_str).unwrap_or("420");
    let full_chroma = chroma == "444";
    let parse_size = |s: Option<&String>, fallback: (u32, u32)| -> (u32, u32) {
        s.and_then(|v| v.split_once('x'))
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .unwrap_or(fallback)
    };
    let (cw, ch) = parse_size(args.get(3), (1920, 1080));
    let (w, h) = parse_size(args.get(4), (1280, 720));
    let code = match mode {
        "pixels" => {
            let filter = match args.get(2).map(String::as_str).unwrap_or("auto") {
                "auto" => None,
                "bicubic" => Some(ferrous_core::ScaleFilter::Bicubic),
                "lanczos" => Some(ferrous_core::ScaleFilter::Lanczos),
                "area" => Some(ferrous_core::ScaleFilter::Area),
                other => {
                    eprintln!("unknown filter {other}: auto|bicubic|lanczos|area");
                    return;
                }
            };
            pixels(full_chroma, cw, ch, (w, h), filter)
        }
        "bench" => {
            let path = args.get(1).map(String::as_str).unwrap_or("gpu");
            let chroma = args.get(2).map(String::as_str).unwrap_or("420");
            let secs = args
                .get(3)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(10);
            bench(path, chroma == "444", cw, ch, (w, h), secs)
        }
        other => {
            eprintln!("unknown mode {other}: pixels|bench");
            2
        }
    };
    std::process::exit(code);
}
