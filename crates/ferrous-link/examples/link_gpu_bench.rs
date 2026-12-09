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

// ---------------------------------------------------------------------------
// The receiver-side A/B (AUDIT-LINK-FULL 14.19): what keeping Link pictures on the GPU saves, and
// what the L10 copy cost. `link_gpu_bench ab [secs] [runs] [WxH]`.
//
// Both arms are the same run: one real LinkSender (h264_nvenc) feeding one real LinkReceiver in this
// process, the same animated 60 fps NV12 scene at the same bitrate, the same consumer (ask for the
// NV12/shared picture once per tick and drop it after "drawing"). The only difference is
// `set_gpu_frames`: off = the decoder copies every picture out through a staging texture and `Map`;
// on = the decoder converts on its device and publishes the compositor's shared texture.
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod host {
    //! Process CPU, working set and the build-process sampler. `GetProcessTimes` comes from the
    //! `windows` crate; `K32GetProcessMemoryInfo` is declared here because the crate's feature set
    //! for this package does not include `Win32_System_ProcessStatus` (one stable kernel32 export,
    //! no new dependency).

    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn ticks(t: FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }

    /// Kernel + user seconds this process has used so far.
    pub fn cpu_seconds() -> f64 {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: the current-process pseudo-handle and four out parameters.
        let r = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if r.is_err() {
            return 0.0;
        }
        // FILETIME's unit is 100 ns.
        (ticks(kernel) + ticks(user)) as f64 * 1e-7
    }

    /// `PROCESS_MEMORY_COUNTERS`, exactly as psapi defines it (all `SIZE_T` after two `DWORD`s).
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct MemoryCounters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut MemoryCounters,
            cb: u32,
        ) -> i32;
    }

    /// (working set now, peak working set), in bytes.
    pub fn memory() -> Option<(usize, usize)> {
        let cb = std::mem::size_of::<MemoryCounters>() as u32;
        let mut counters = MemoryCounters {
            cb,
            ..Default::default()
        };
        // SAFETY: the current-process pseudo-handle, a struct sized by its own `cb`, and the API's
        // own return code.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess().0, &mut counters, cb) } != 0;
        ok.then_some((counters.working_set, counters.peak_working_set))
    }

    /// How many `cargo`/`rustc` processes are alive right now (other lanes compile on this box).
    pub fn build_processes() -> usize {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32First, Process32Next, PROCESSENTRY32,
            TH32CS_SNAPPROCESS,
        };
        // SAFETY: the snapshot is closed below; `entry` is sized as the API requires.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return 0;
            };
            let mut entry = PROCESSENTRY32 {
                dwSize: std::mem::size_of::<PROCESSENTRY32>() as u32,
                ..Default::default()
            };
            let mut count = 0;
            let mut more = Process32First(snapshot, &mut entry).is_ok();
            while more {
                // `szExeFile` is a CHAR array; a NUL-terminated ASCII name.
                let name: Vec<u8> = entry
                    .szExeFile
                    .iter()
                    .take_while(|&&c| c != 0)
                    .map(|&c| c as u8)
                    .collect();
                if name.eq_ignore_ascii_case(b"cargo.exe")
                    || name.eq_ignore_ascii_case(b"rustc.exe")
                {
                    count += 1;
                }
                more = Process32Next(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
            count
        }
    }
}

/// The picture both arms send: video-range NV12 at the link's size, the shape the compositor hands a
/// Hardware link. The FFmpeg path takes `nv12` as it is, so the harness is not converting the full
/// BGRA picture on the CPU for every frame.
fn nv12_frames(w: u32, h: u32, count: usize) -> Vec<VideoFrame> {
    let (wi, hi) = (w as usize, h as usize);
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let mut planes = vec![0u8; wi * hi * 3 / 2];
        for y in 0..hi {
            for x in 0..wi {
                // A moving pattern: no two ticks are the same picture, so the sender's static check
                // cannot turn 60 fps into one refresh a second.
                planes[y * wi + x] = ((x * 3 + y * 2 + k * 17) & 0xff) as u8;
            }
        }
        for i in 0..wi * hi / 4 {
            planes[wi * hi + i * 2] = 90;
            planes[wi * hi + i * 2 + 1] = 150;
        }
        let mut f = VideoFrame::from_nv12(w, h, Arc::new(planes));
        f.nv12 = f.src_nv12.take();
        out.push(f);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Arm {
    /// `set_gpu_frames` on (the compositor's adapter stands in for itself here: the default one).
    gpu: bool,
    /// The pre-L10 copy path (`gpu_path::force_copy_path`).
    copy: bool,
    /// The §14.20 ring clamp: `true` = the shipping rule (cap ≤ slots - 2), `false` = the old shape.
    clamp: bool,
    /// Ring depth for this arm (`gpu_ring::set_slots_for_measurement`); `None` = the built default.
    slots: Option<usize>,
}

impl Arm {
    fn label(self) -> &'static str {
        match (self.gpu, self.copy) {
            (false, _) => "cpu",
            (true, false) => "gpu",
            (true, true) => "gpu-copy",
        }
    }

    /// `cpu`, `gpu@6`, `gpu-copy@8`: the label plus the ring depth it ran with.
    fn name(self) -> String {
        let base = match self.slots {
            None => self.label().to_string(),
            Some(n) => format!("{}@{n}", self.label()),
        };
        if self.gpu && !self.clamp {
            format!("{base}-noclamp")
        } else {
            base
        }
    }
}

#[derive(Clone, Default)]
struct Run {
    secs: f64,
    displayed: u64,
    decoded: u64,
    dropped: u64,
    late: u64,
    pushed: u64,
    sent: u64,
    kbps: u32,
    cpu_s: f64,
    working_set_mb: f64,
    /// Dedicated VRAM in use at the end of the arm, MB (the L10 copy's private target shows here).
    vram_mb: f64,
    /// The ring depth the decoder built (what `gpu_ring::slots()` said at construction).
    slots: usize,
    /// Pictures the receiver's timeline held (queue + the one showing), sampled every tick.
    timeline_mean: f64,
    timeline_max: u32,
    /// Pictures the adaptive cap at the end of the run, and the p95 that produced it.
    timeline_cap: u32,
    timeline_p95_ms: f32,
    /// Max depth in the second half of the window (steady state, after warm-up) and the number of
    /// ticks where the timeline alone held enough pictures to fill the ring.
    timeline_max_late: u32,
    timeline_deep: u64,
    /// Slot-busy events after the adaptive cap had converged to the floor (the first seconds of a
    /// session run with the cap still descending from the ceiling, which is where bursts pin slots).
    busy_after_cap: u64,
    secs_after_cap: f64,
    builds_max: usize,
    gpu: Option<ferrous_link::gpu_path::GpuPathStatus>,
}

impl Run {
    fn fps(&self) -> f64 {
        self.displayed as f64 / self.secs.max(1e-9)
    }

    fn cpu_pct(&self) -> f64 {
        self.cpu_s / self.secs.max(1e-9) * 100.0
    }

    /// Process CPU per displayed picture, ms.
    fn cpu_ms_per_picture(&self) -> f64 {
        self.cpu_s * 1000.0 / self.displayed.max(1) as f64
    }

    /// Share of the published pictures that went straight into a ring slot (L10), 0..1.
    fn direct_ratio(&self) -> Option<f64> {
        self.gpu.as_ref().and_then(|g| match g.direct + g.copies {
            0 => None,
            n => Some(g.direct as f64 / n as f64),
        })
    }

    /// Pictures lost (superseded, or dropped by the ring clamp), per 1000 displayed pictures.
    fn dropped_per_1000(&self) -> f64 {
        self.dropped as f64 * 1000.0 / self.displayed.max(1) as f64
    }

    /// Pictures that found every slot held, per 1000 published pictures.
    fn busy_per_1000(&self) -> f64 {
        self.gpu.as_ref().map_or(0.0, |g| {
            let published = g.on_gpu.max(1) as f64;
            g.slot_busy as f64 * 1000.0 / published
        })
    }
}

/// One arm: a fresh sender and receiver, warmed up, then `secs` of the same 60 fps loop.
#[cfg(windows)]
fn run_arm(arm: Arm, secs: u64, size: (u32, u32), frames: &[VideoFrame]) -> Option<Run> {
    use std::sync::atomic::Ordering;
    ferrous_link::gpu_path::force_copy_path(arm.copy);
    ferrous_link::gpu_ring::set_slots_for_measurement(arm.slots);
    ferrous_link::receiver::set_cap_clamp_for_measurement(Some(arm.clamp));
    ferrous_link::set_gpu_frames(if arm.gpu {
        ferrous_link::default_adapter_luid()
    } else {
        None
    });
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        listener.local_addr().ok()?.port()
    };
    let ffmpeg = ferrous_encode::ffmpeg::locate("");
    let sender = LinkSender::start(SenderConfig {
        name: "l9-ab".into(),
        codec: LinkCodec::Hardware {
            encoder: "h264_nvenc".into(),
            bitrate_kbps: 6000,
            preset: 6,
        },
        width: size.0,
        height: size.1,
        fps: 60,
        port,
        pin: String::new(),
        audio: false,
        ffmpeg: ffmpeg.clone(),
        external_stream: false,
    })
    .map_err(|e| eprintln!("{}: sender: {e:#}", arm.label()))
    .ok()?;
    let rx = ferrous_link::LinkReceiver::start(&format!("127.0.0.1:{port}"), "", ffmpeg, None);
    let period = Duration::from_secs_f64(1.0 / 60.0);
    let mut pushed = 0u64;
    // Connect and get the first picture through the decoder before the clock starts: the first
    // keyframe, the decoder's device and the conversion objects are setup, not cost under test.
    let wait = Instant::now();
    while sender.stats.clients.load(Ordering::Relaxed) == 0
        || rx.stats.frames_displayed.load(Ordering::Relaxed) == 0
    {
        if wait.elapsed() > Duration::from_secs(20) {
            eprintln!(
                "{}: no receiver/picture after 20 s (clients {}, sent {}, received {}, decoded {}, \
                 state {:?}, error {:?})",
                arm.label(),
                sender.stats.clients.load(Ordering::Relaxed),
                sender.stats.frames_sent.load(Ordering::Relaxed),
                rx.stats.frames_received.load(Ordering::Relaxed),
                rx.stats.frames_decoded.load(Ordering::Relaxed),
                rx.stats.session_state(),
                rx.stats.error.lock().clone(),
            );
            return None;
        }
        sender.push_frame(&frames[(pushed as usize) % frames.len()]);
        pushed += 1;
        // Poll like the measured loop does: the timeline counts a consumer by its polls, and with
        // none it trims the ring and never hands a picture out (`awaiting_picture`).
        let _ = rx.latest_nv12_frame();
        std::thread::sleep(Duration::from_millis(16));
    }
    // Warm up: the first picture through the pacer is not the steady state (the timeline fills and
    // drains once, the video processor and the ring are made here), and measuring that transient
    // would charge it to every arm's "max depth".
    let warm = Instant::now();
    while warm.elapsed() < Duration::from_millis(1500) {
        sender.push_frame(&frames[(pushed as usize) % frames.len()]);
        pushed += 1;
        let _ = rx.latest_nv12_frame();
        std::thread::sleep(Duration::from_millis(16));
    }
    let base = (
        rx.stats.frames_displayed.load(Ordering::Relaxed),
        rx.stats.frames_decoded.load(Ordering::Relaxed),
        rx.stats.frames_dropped.load(Ordering::Relaxed),
        sender.stats.frames_sent.load(Ordering::Relaxed),
    );
    let ticks = secs * 60;
    let start = Instant::now();
    let cpu0 = host::cpu_seconds();
    let mut working_set_peak = 0usize;
    // VRAM sampled while the arm runs: the value at the end is taken after the pictures are dropped,
    // and DXGI's current usage lags frees, so an end-of-run reading can be a slot or two low.
    let mut vram_peak = 0.0f64;
    let mut builds_max = 0usize;
    // How many pictures the timeline holds: what actually pins ring slots (14.20).
    let (mut timeline_sum, mut timeline_max, mut timeline_samples) = (0u64, 0u32, 0u64);
    let (mut timeline_late_max, mut timeline_deep) = (0u32, 0u64);
    let slots = ferrous_link::gpu_ring::slots();
    // When the adaptive cap first reaches the floor, and the busy counter at that moment: it tells a
    // transient (cap still descending from 32) from a steady-state cost.
    let mut converged: Option<(u64, u64)> = None;
    for i in 0..ticks {
        let head = start + period * (i as u32 + 1);
        sender.push_frame(&frames[(pushed as usize) % frames.len()]);
        pushed += 1;
        // What a GPU compositor does each render tick: take the NV12/shared picture, draw it, drop
        // it. Nothing is drawn here, so what is left is the decoder's own cost in each arm.
        let _ = rx.latest_nv12_frame();
        let held = rx.stats.timeline_frames.load(Ordering::Relaxed);
        timeline_sum += u64::from(held);
        timeline_max = timeline_max.max(held);
        timeline_samples += 1;
        if i >= ticks / 2 {
            timeline_late_max = timeline_late_max.max(held);
        }
        if held as usize >= slots && arm.gpu {
            timeline_deep += 1;
        }
        if i % 6 == 0 {
            if let Some((working, _)) = host::memory() {
                working_set_peak = working_set_peak.max(working);
            }
        }
        if i % 30 == 0 {
            if let Some(usage) = ferrous_render::process_usage() {
                vram_peak = vram_peak.max(usage.vram_mb());
            }
        }
        if i % 60 == 0 {
            builds_max = builds_max.max(host::build_processes());
            if converged.is_none() && arm.gpu {
                let cap = rx.stats.timeline_cap.load(Ordering::Relaxed);
                if (1..=6).contains(&cap) {
                    let busy = ferrous_link::gpu_path::statuses()
                        .first()
                        .map_or(0, |g| g.slot_busy);
                    converged = Some((i, busy));
                }
            }
        }
        if let Some(left) = head.checked_duration_since(Instant::now()) {
            std::thread::sleep(left);
        }
    }
    let secs_ran = start.elapsed().as_secs_f64();
    let cpu = host::cpu_seconds() - cpu0;
    let gpu = ferrous_link::gpu_path::statuses().into_iter().next();
    let (busy_after_cap, secs_after_cap) = match (converged, &gpu) {
        (Some((tick, busy_then)), Some(g)) => (
            g.slot_busy.saturating_sub(busy_then),
            (ticks.saturating_sub(tick)) as f64 / 60.0,
        ),
        _ => (0, 0.0),
    };
    let run = Run {
        secs: secs_ran,
        displayed: rx.stats.frames_displayed.load(Ordering::Relaxed) - base.0,
        decoded: rx.stats.frames_decoded.load(Ordering::Relaxed) - base.1,
        dropped: rx.stats.frames_dropped.load(Ordering::Relaxed) - base.2,
        late: rx.stats.frames_late.load(Ordering::Relaxed),
        pushed,
        sent: sender.stats.frames_sent.load(Ordering::Relaxed) - base.3,
        kbps: sender.stats.kbps.load(Ordering::Relaxed),
        cpu_s: cpu,
        working_set_mb: working_set_peak as f64 / (1024.0 * 1024.0),
        vram_mb: vram_peak,
        slots: ferrous_link::gpu_ring::slots(),
        timeline_mean: timeline_sum as f64 / timeline_samples.max(1) as f64,
        timeline_max,
        timeline_cap: rx.stats.timeline_cap.load(Ordering::Relaxed),
        timeline_p95_ms: rx.stats.timeline_cap_p95_us.load(Ordering::Relaxed) as f32 / 1000.0,
        timeline_max_late: timeline_late_max,
        timeline_deep,
        busy_after_cap,
        secs_after_cap,
        builds_max,
        gpu,
    };
    drop(rx);
    drop(sender);
    ferrous_link::gpu_path::force_copy_path(false);
    ferrous_link::gpu_ring::set_slots_for_measurement(None);
    ferrous_link::receiver::set_cap_clamp_for_measurement(None);
    ferrous_link::set_gpu_frames(None);
    Some(run)
}

#[cfg(not(windows))]
fn run_arm(_: Arm, _: u64, _: (u32, u32), _: &[VideoFrame]) -> Option<Run> {
    None
}

fn print_run(arm: Arm, run: usize, of: u32, r: &Run) {
    let contended = match r.builds_max {
        0 => String::new(),
        n => format!(" [contended: {n} cargo/rustc]"),
    };
    let (state, on_gpu, mem, direct, copies, busy, fails, rebuilds) = match &r.gpu {
        Some(g) => (
            g.state,
            g.on_gpu,
            g.in_memory,
            g.direct,
            g.copies,
            g.slot_busy,
            g.failures,
            g.rebuilds,
        ),
        None => ("none", 0, 0, 0, 0, 0, 0, 0),
    };
    println!(
        "{:<12} {run}/{of} {:>4.1}s | displayed {:>4} ({:>5.1}/s) decoded {:>4} dropped {:>3} late {:>3} | \
         cpu {:>5.2}s ({:>5.1}% of a core){contended} | ws peak {:>6.0} MB vram {:>6.1} MB | \
         sent {}/{} {} kbps | tl {:>4.1}/{:>2} cap {:>2} (p95 {:>5.1}) | \
         gpu {state} on_gpu {on_gpu} mem {mem} direct {direct} copies {copies} busy {busy} \
         fails {fails} rebuilds {rebuilds}",
        arm.name(),
        r.secs,
        r.displayed,
        r.fps(),
        r.decoded,
        r.dropped,
        r.late,
        r.cpu_s,
        r.cpu_pct(),
        r.working_set_mb,
        r.vram_mb,
        r.sent,
        r.pushed,
        r.kbps,
        r.timeline_mean,
        r.timeline_max,
        r.timeline_cap,
        r.timeline_p95_ms,
    );
}

/// The A/B: `cpu` (one arm), then `gpu` and `gpu-copy` at every requested ring depth, interleaved run
/// by run. With no depth list it is the 14.19 A/B at the built ring; with `4,6,8` it is 14.20's ring
/// experiment.
#[cfg(windows)]
fn ab(secs: u64, runs: u32, size: (u32, u32), depths: &[Option<usize>], clamps: &[bool]) -> i32 {
    if !size.0.is_multiple_of(2) || !size.1.is_multiple_of(2) || size.0 < 64 || size.1 < 64 {
        eprintln!(
            "{}x{}: NV12 needs an even size and at least 64x64",
            size.0, size.1
        );
        return 2;
    }
    if ferrous_link::default_adapter_luid().is_none() {
        eprintln!("no adapter to publish on; this needs a machine with a GPU");
        return 2;
    }
    let frames = nv12_frames(size.0, size.1, 8);
    println!(
        "link gpu A/B: {}x{} h264_nvenc 6000 kbps 60 fps, {secs} s per run, {runs} run(s) per arm",
        size.0, size.1
    );
    println!(
        "arms: cpu = GPU pictures off (staging copy + Map), gpu = on and blitted into the ring slot, \
         gpu-copy = on with the pre-L10 copy forced; @N = a ring of N slots; -noclamp = the timeline \
         cap is not limited by the ring (the shape before 14.20)"
    );
    println!(
        "one process holds the sender, the receiver and this loop; the encoder runs in FFmpeg's own \
         process and is not counted\n"
    );
    // The cpu arm needs no ring, so it runs once; the gpu arm runs at every (depth, clamp) pair, and
    // the copy arm once per depth at the shipping clamp.
    let mut arms = vec![Arm {
        gpu: false,
        copy: false,
        slots: None,
        clamp: true,
    }];
    for depth in depths {
        for clamp in clamps {
            arms.push(Arm {
                gpu: true,
                copy: false,
                slots: *depth,
                clamp: *clamp,
            });
        }
        arms.push(Arm {
            gpu: true,
            copy: true,
            slots: *depth,
            clamp: true,
        });
    }
    // Interleaved, not grouped by arm: other lanes compile on this box, and grouping would reward
    // whichever arm happened to run during a quiet spell.
    let mut results: Vec<(Arm, Vec<Run>)> = arms.iter().map(|a| (*a, Vec::new())).collect();
    for run in 0..runs {
        for (i, arm) in arms.iter().enumerate() {
            match run_arm(*arm, secs, size, &frames) {
                Some(r) => {
                    print_run(*arm, run as usize + 1, runs, &r);
                    results[i].1.push(r);
                }
                None => {
                    eprintln!("{}: run {} produced no measurement", arm.name(), run + 1);
                }
            }
        }
    }
    let mean = |runs: &[Run], f: fn(&Run) -> f64| -> Option<(f64, f64, f64)> {
        if runs.is_empty() {
            return None;
        }
        let v: Vec<f64> = runs.iter().map(f).collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        Some((
            mean,
            v.iter().copied().fold(f64::MAX, f64::min),
            v.iter().copied().fold(f64::MIN, f64::max),
        ))
    };
    println!(
        "\narm          cpu s (min..max)      % of a core          cpu ms/picture     direct %  drop/1000  \
         busy/1000  timeline mean/max (cap)   vram MiB  slots"
    );
    for (arm, rs) in &results {
        let cpu = mean(rs, |r| r.cpu_s);
        let pct = mean(rs, |r| r.cpu_pct());
        let per = mean(rs, |r| r.cpu_ms_per_picture());
        let direct = mean(rs, |r| r.direct_ratio().unwrap_or(f64::NAN));
        let busy = mean(rs, |r| r.busy_per_1000());
        let tl_mean = mean(rs, |r| r.timeline_mean);
        let vram = mean(rs, |r| r.vram_mb);
        let cap = mean(rs, |r| f64::from(r.timeline_cap));
        match (cpu, pct, per, direct, busy, tl_mean, vram, cap) {
            (Some(c), Some(p), Some(m), Some(d), Some(b), Some(t), Some(v), Some(cp)) => println!(
                "{:<12} {:>5.2} ({:.2}..{:.2})  {:>5.1} ({:.1}..{:.1})  {:>5.2} ({:.2}..{:.2})  \
                 {:>6}  {:>8.1}  {:>9.1}  {:>5.1}/{:<2} ({:.0})  {:>6.1}  {}",
                arm.name(),
                c.0,
                c.1,
                c.2,
                p.0,
                p.1,
                p.2,
                m.0,
                m.1,
                m.2,
                if d.0.is_nan() {
                    "-".to_string()
                } else {
                    format!("{:.1}", d.0 * 100.0)
                },
                mean(rs, |r| r.dropped_per_1000()).map_or(0.0, |m| m.0),
                b.0,
                t.0,
                rs.iter().map(|r| r.timeline_max).max().unwrap_or(0),
                cp.0,
                v.0,
                rs.first().map_or(0, |r| r.slots),
            ),
            _ => println!("{:<12} (no successful run)", arm.name()),
        }
    }
    let of = |arm: Arm| -> Vec<Run> {
        results
            .iter()
            .find(|(a, _)| *a == arm)
            .map(|(_, rs)| rs.clone())
            .unwrap_or_default()
    };
    let cpu_mean = mean(&of(arms[0]), |r| r.cpu_s);
    let cpu_pics = mean(&of(arms[0]), |r| r.displayed as f64).map_or(1.0, |m| m.0.max(1.0));
    for clamp in clamps {
        for depth in depths {
            let gpu = Arm {
                gpu: true,
                copy: false,
                slots: *depth,
                clamp: *clamp,
            };
            let Some(g) = mean(&of(gpu), |r| r.cpu_s) else {
                continue;
            };
            let Some(c) = cpu_mean else { continue };
            let delta = c.0 - g.0;
            let printed = of(gpu);
            println!(
            "\n{} vs cpu: {:+.2} s of process CPU per {} s run ({:+.2}% of a core), i.e. {:+.2} ms per \
             displayed picture; direct {:.1} % of pictures, {:.0} slot-busy per 1000 ({} of them after \
             the cap reached the floor, over {:.1} s), {:.1} dropped per 1000, timeline held {:.1} on \
             average, at most {} ({} in the second half), deep ticks {}; its adaptive cap {:.0}",
            gpu.name(),
            -delta,
            secs,
            -delta / secs as f64 * 100.0,
            -delta * 1000.0 / cpu_pics,
            printed
                .iter()
                .filter_map(|r| r.direct_ratio())
                .sum::<f64>()
                / printed.len().max(1) as f64
                * 100.0,
            mean(&printed, |r| r.busy_per_1000()).map_or(0.0, |m| m.0),
            printed.iter().map(|r| r.busy_after_cap).max().unwrap_or(0),
            printed
                .iter()
                .map(|r| r.secs_after_cap)
                .fold(0.0, f64::max),
            mean(&printed, |r| r.dropped_per_1000()).map_or(0.0, |m| m.0),
            mean(&printed, |r| r.timeline_mean).map_or(0.0, |m| m.0),
            printed.iter().map(|r| r.timeline_max).max().unwrap_or(0),
            printed
                .iter()
                .map(|r| r.timeline_max_late)
                .max()
                .unwrap_or(0),
            printed.iter().map(|r| r.timeline_deep).max().unwrap_or(0),
            mean(&printed, |r| f64::from(r.timeline_cap)).map_or(0.0, |m| m.0),
        );
        }
    }
    // The copy's measurable cost, at each depth: VRAM only (the copy is GPU work, not CPU).
    for depth in depths {
        let direct = Arm {
            gpu: true,
            copy: false,
            slots: *depth,
            clamp: true,
        };
        let copy = Arm {
            gpu: true,
            copy: true,
            slots: *depth,
            clamp: true,
        };
        let (Some(d), Some(c)) = (
            mean(&of(direct), |r| r.vram_mb),
            mean(&of(copy), |r| r.vram_mb),
        ) else {
            continue;
        };
        let (Some(dc), Some(cc)) = (mean(&of(direct), |r| r.cpu_s), mean(&of(copy), |r| r.cpu_s))
        else {
            continue;
        };
        println!(
            "{}: forcing the pre-L10 copy costs {:+.1} MiB of dedicated VRAM ({:.1} vs {:.1} MiB) and \
             {:+.2} s of process CPU per {} s (not a CPU cost: the copy is GPU work)",
            copy.name(),
            c.0 - d.0,
            c.0,
            d.0,
            cc.0 - dc.0,
            secs,
        );
    }
    // What a slot costs in VRAM, measured: the deepest ring against the shallowest, and against the
    // built default when it is in the list.
    let depths_present: Vec<Option<usize>> = depths
        .iter()
        .copied()
        .filter(|d| {
            of(Arm {
                gpu: true,
                copy: false,
                slots: *d,
                clamp: true,
            })
            .iter()
            .any(|r| r.gpu.is_some())
        })
        .collect();
    if depths_present.len() >= 2 {
        let base = depths_present[0];
        let base_vram = mean(
            &of(Arm {
                gpu: true,
                copy: false,
                slots: base,
                clamp: true,
            }),
            |r| r.vram_mb,
        )
        .map_or(0.0, |m| m.0);
        let base_n = base.unwrap_or(ferrous_link::gpu_ring::SLOTS);
        for d in &depths_present[1..] {
            let vram = mean(
                &of(Arm {
                    gpu: true,
                    copy: false,
                    slots: *d,
                    clamp: true,
                }),
                |r| r.vram_mb,
            )
            .map_or(0.0, |m| m.0);
            let n = d.unwrap_or(ferrous_link::gpu_ring::SLOTS);
            println!(
                "ring {base_n} -> {n} slots: {:+.1} MiB of dedicated VRAM ({:+.2} MiB per slot)",
                vram - base_vram,
                (vram - base_vram) / (n.saturating_sub(base_n).max(1)) as f64,
            );
        }
    }
    println!(
        "\nlimits - read before using these numbers:\n\
         * one process: sender, receiver and the poll loop. The encoder is FFmpeg's child process and \
         is not counted; the pipe write and this loop are, identically in every arm.\n\
         * loopback: no PCIe share, no 1 GbE, no second clock. This shows the receiver-side decoder CPU \
         and which path was taken. It does not show the 2070S's decode-engine cost, nor behaviour on \
         a real network (jitter, retransmission, bufferbloat).\n\
         * nothing is drawn: the GPU compositor's upload of NV12 planes (the fallback's other half) and \
         the draw are absent, so the cpu arm is a floor, not the app's full cost.\n\
         * absolute figures are [contended] when cargo/rustc ran during the arm; the on/off delta is \
         the result."
    );
    if results.iter().all(|(_, rs)| rs.is_empty()) {
        return 2;
    }
    // The gates of this harness: the gpu arms must really have kept pictures on the GPU (no
    // read-back) and taken the direct blit, and a forced copy arm must have copied.
    let gpu_ok = results
        .iter()
        .filter(|(a, _)| a.gpu && !a.copy)
        .any(|(_, rs)| {
            rs.iter()
                .any(|r| r.gpu.as_ref().is_some_and(|g| g.on_gpu > 0))
        });
    let copies = results
        .iter()
        .filter(|(a, _)| a.copy)
        .flat_map(|(_, rs)| rs.iter())
        .count();
    let copy_ok = results.iter().filter(|(a, _)| a.copy).any(|(_, rs)| {
        rs.iter().any(|r| {
            r.gpu
                .as_ref()
                .is_some_and(|g| g.copies > 0 && g.direct == 0)
        })
    });
    if !gpu_ok {
        eprintln!("no gpu arm kept a picture on the GPU (state/none); the A/B is not valid");
        return 1;
    }
    if copies > 0 && !copy_ok {
        eprintln!("the forced copy path did not report copies; its arm is not valid");
        return 1;
    }
    0
}

#[cfg(not(windows))]
fn ab(_: u64, _: u32, _: (u32, u32), _: &[Option<usize>], _: &[bool]) -> i32 {
    eprintln!("the GPU picture A/B is Windows only");
    2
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
        "ab" => {
            // `link_gpu_bench ab [secs] [runs] [WxH] [slots]`: the receiver-side A/B (C8/L9 + L10) and
            // the ring-depth experiment (14.20). `slots` is `4,6,8` (omitted = the built ring), `clamp` is
            // `on,off` (omitted = on, the shipping rule).
            let secs = args
                .get(1)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(10);
            let runs = args.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(2);
            let size = parse_size(args.get(3), (1920, 1080));
            let depths: Vec<Option<usize>> = match args.get(4) {
                Some(list) => list
                    .split(',')
                    .filter_map(|s| s.trim().parse::<usize>().ok())
                    .filter(|n| (2..=16).contains(n))
                    .map(Some)
                    .collect(),
                None => vec![None],
            };
            if depths.is_empty() {
                eprintln!("no usable ring depth in that list (2..=16, e.g. 4,6,8)");
                return;
            }
            // `clamp` (5th argument): `on` = the shipping §14.20 rule, `off` = the shape before it.
            let clamps: Vec<bool> = match args.get(5).map(String::as_str) {
                None => vec![true],
                Some(list) => {
                    let v: Vec<bool> = list
                        .split(',')
                        .filter_map(|s| match s.trim() {
                            "on" => Some(true),
                            "off" => Some(false),
                            _ => None,
                        })
                        .collect();
                    if v.is_empty() {
                        eprintln!("no usable clamp in that list (on,off)");
                        return;
                    }
                    v
                }
            };
            ab(secs, runs, size, &depths, &clamps)
        }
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
            eprintln!("unknown mode {other}: pixels|bench|ab");
            2
        }
    };
    std::process::exit(code);
}
