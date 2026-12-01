//! After-only probes for the OBS-inspired rendering changes.
//!
//! These use APIs that do not exist at the baseline commit (`ef4db1b`):
//! `Renderer::compose_auxiliary_preview`, `Renderer::set_nv12_size` and
//! `GpuCompositor::convert_nv12_for`. Keep them out of `perf_obs.rs` so the base harness still
//! compiles against `ef4db1b`.
//!
//! Run with:
//!
//! ```text
//! cargo test -p ferrous-render --release --test perf_obs_after -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Same method as `perf_obs.rs`: deterministic frames, `Instant`, 50 warmup + 100 measured,
//! median and nearest-rank p95. Every full composition calls `force_next_draw()`.

use std::time::Instant;

use ferrous_core::{Transform, VideoFrame};
use ferrous_output::convert::{Converter, YuvLayout};
use ferrous_render::filters::GpuFilter;
use ferrous_render::{preview_rgba, preview_size, GpuCompositor, Layer, Renderer};

const NO_FILTERS: &[GpuFilter] = &[];
const WARMUP: usize = 50;
const ITERS: usize = 100;

fn measure<F: FnMut()>(warmup: usize, iters: usize, mut f: F) -> (f64, f64) {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        f();
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    stats(&mut samples)
}

fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = if n.is_multiple_of(2) {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    } else {
        samples[n / 2]
    };
    let idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    (median, samples[idx])
}

fn report(name: &str, (median, p95): (f64, f64)) {
    println!("perf\t{name}\tmedian_ms={median:.3}\tp95_ms={p95:.3}");
}

fn report_speedup(name: &str, old: f64, new: f64) {
    println!(
        "perf\t{name} speedup\t{:.2}x\t(old={old:.3}ms new={new:.3}ms)",
        old / new
    );
}

fn pattern(width: u32, height: u32, seed: u32) -> VideoFrame {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    for (y, row) in data.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = x as u32;
            let y = y as u32;
            let s = seed.wrapping_mul(2_654_435_761);
            px[0] = (x.wrapping_mul(3) ^ y.wrapping_mul(5) ^ s) as u8;
            px[1] = (x.wrapping_mul(7) ^ y.wrapping_mul(2) ^ (s >> 8)) as u8;
            px[2] = (x.wrapping_mul(5) ^ y.wrapping_mul(11) ^ (s >> 16)) as u8;
            px[3] = 255;
        }
    }
    VideoFrame::new(width, height, data)
}

struct Scene {
    frames: Vec<VideoFrame>,
    transforms: Vec<Transform>,
}

fn ten_layer_scene() -> Scene {
    let mut scene = Scene {
        frames: vec![pattern(2560, 1440, 1)],
        transforms: vec![Transform::default()],
    };
    for i in 0..9u32 {
        let (col, row) = (i % 3, i / 3);
        scene.frames.push(pattern(640, 360, 10 + i));
        scene.transforms.push(Transform {
            x: 100.0 + col as f32 * 780.0,
            y: 100.0 + row as f32 * 400.0,
            ..Transform::default()
        });
    }
    scene
}

fn layers<'a>(scene: &'a Scene, filters: &'a [GpuFilter]) -> Vec<Layer<'a>> {
    scene
        .frames
        .iter()
        .zip(&scene.transforms)
        .enumerate()
        .map(|(i, (frame, transform))| Layer {
            frame,
            transform: *transform,
            filters: if i == 0 { filters } else { NO_FILTERS },
        })
        .collect()
}

fn gpu_renderer(width: u32, height: u32) -> Renderer {
    let (r, err) = Renderer::new(width, height, true);
    assert!(
        r.is_gpu(),
        "the GPU renderer was not available ({err:?}); these probes need the GPU path"
    );
    println!("perf\tadapter\t{}\t{}", r.describe(), std::env::consts::OS);
    r
}

fn crop_bgra_to_rgba(frame: &VideoFrame, crop: (u32, u32, u32, u32)) -> Vec<u8> {
    let (cx, cy, cw, ch) = crop;
    let w = frame.width as usize;
    let row = cw as usize * 4;
    let mut rgba = vec![0u8; row * ch as usize];
    for (y, dst) in rgba.chunks_exact_mut(row).enumerate() {
        let start = ((cy as usize + y) * w + cx as usize) * 4;
        let src = &frame.data[start..start + row];
        for (px, out) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0)
        {
            out[0] = px[2];
            out[1] = px[1];
            out[2] = px[0];
            out[3] = 255;
        }
    }
    rgba
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut sum = 0f64;
    for (x, y) in a.iter().zip(b) {
        let d = *x as f64 - *y as f64;
        sum += d * d;
    }
    if sum == 0.0 {
        f64::INFINITY
    } else {
        let mse = sum / a.len().max(1) as f64;
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

// ------------------------------------------------------ auxiliary preview paths

/// Multiview thumbnail: full 1440p compose + `preview_rgba(360)` against the auxiliary preview
/// pass at the same 360x203.
#[test]
#[ignore]
fn after_multiview_auxiliary_preview() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut r = gpu_renderer(2560, 1440);
    r.set_bgra(true);
    let (ow, oh) = preview_size(2560, 1440, 360);
    assert_eq!((ow, oh), (360, 203));

    let old = measure(WARMUP, ITERS, || {
        r.force_next_draw();
        let composed = r.compose_timed(&ls);
        let _ = preview_rgba(&composed.frame, 360);
    });
    report("multiview old: full compose + preview_rgba(360)", old);

    let new = measure(WARMUP, ITERS, || {
        let _ = r
            .compose_auxiliary_preview(&ls, (ow, oh), None)
            .expect("an auxiliary preview");
    });
    report("multiview new: compose_auxiliary_preview(360x203)", new);
    report_speedup("multiview", old.0, new.0);
}

/// Source projector: full 1440p compose then an 800x600 BGRA->RGBA row crop, against the auxiliary
/// preview pass with an explicit 800x600 crop.
#[test]
#[ignore]
fn after_projector_auxiliary_preview() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut r = gpu_renderer(2560, 1440);
    r.set_bgra(true);
    let crop = (0u32, 0u32, 800u32, 600u32);

    let old = measure(WARMUP, ITERS, || {
        r.force_next_draw();
        let composed = r.compose_timed(&ls);
        let _ = crop_bgra_to_rgba(&composed.frame, crop);
    });
    report("projector old: full compose + 800x600 BGRA->RGBA crop", old);

    let new = measure(WARMUP, ITERS, || {
        let _ = r
            .compose_auxiliary_preview(&ls, (800, 600), Some(crop))
            .expect("an auxiliary projector preview");
    });
    report(
        "projector new: compose_auxiliary_preview(800x600 crop)",
        new,
    );
    report_speedup("projector", old.0, new.0);

    // Quality: the crop path should be the same pixels as the full-canvas crop.
    r.force_next_draw();
    let full = r.compose_timed(&ls).frame;
    let want = crop_bgra_to_rgba(&full, crop);
    let (got, dims) = r
        .compose_auxiliary_preview(&ls, (800, 600), Some(crop))
        .expect("a cropped preview");
    assert_eq!(dims, (800, 600));
    println!(
        "perf\tprojector quality\tmax_delta={}\tpsnr={:.2}dB",
        max_delta(&got, &want),
        psnr(&got, &want)
    );
}

// ------------------------------------------------------------- scaled NV12

/// 1440p -> 1080p and 1440p -> 720p: old BGRA read-back + CPU `Converter` scale, against the
/// GPU's scaled NV12 conversion (`Renderer::set_nv12_size`), consumed through `Converter::ready_made`.
#[test]
#[ignore]
fn after_scaled_nv12() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut r = gpu_renderer(2560, 1440);

    for (name, out) in [("1080p", (1920u32, 1080u32)), ("720p", (1280u32, 720u32))] {
        let conv = Converter::new((2560, 1440), out, YuvLayout::Nv12);
        let mut cpu_out = Vec::new();

        // Old: full BGRA read-back, CPU scale + colour conversion.
        r.set_bgra(true);
        r.set_nv12(false);
        r.set_nv12_size(None);
        let old = measure(WARMUP, ITERS, || {
            r.force_next_draw();
            let composed = r.compose_timed(&ls);
            conv.convert(&composed.frame.data, &mut cpu_out);
        });
        report(
            &format!("scaled NV12 {name} old: BGRA + CPU Converter"),
            old,
        );

        // New: GPU composes, scales and converts to NV12; no BGRA read-back.
        r.set_bgra(false);
        r.set_nv12(true);
        r.set_nv12_size(Some(out));
        let new = measure(WARMUP, ITERS, || {
            r.force_next_draw();
            let composed = r.compose_timed(&ls);
            let nv = conv
                .ready_made(&composed.frame)
                .expect("the GPU's scaled NV12");
            assert_eq!(nv.len(), conv.output_bytes());
        });
        report(
            &format!("scaled NV12 {name} new: GPU convert + no read-back"),
            new,
        );
        report_speedup(&format!("scaled NV12 {name}"), old.0, new.0);
        r.set_nv12_size(None);
    }
    r.set_nv12(true);
    r.set_nv12_size(None);
}

/// Two output geometries from one 1440p canvas: old two full BGRA read-backs + CPU converters,
/// against one compose plus the NV12 pool (`convert_nv12_for`) serving 1080p and 720p.
#[test]
#[ignore]
fn after_multi_geometry_nv12_pool() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut gpu = GpuCompositor::new(2560, 1440).expect("a GPU compositor");
    gpu.set_nv12_jfif(false);
    let conv1080 = Converter::new((2560, 1440), (1920, 1080), YuvLayout::Nv12);
    let conv720 = Converter::new((2560, 1440), (1280, 720), YuvLayout::Nv12);
    let (mut out1080, mut out720) = (Vec::new(), Vec::new());

    gpu.set_want_bgra(true);
    let old = measure(WARMUP, ITERS, || {
        let a = gpu.compose_into(&ls, Vec::new(), false);
        conv1080.convert(&a.data, &mut out1080);
        let b = gpu.compose_into(&ls, Vec::new(), false);
        conv720.convert(&b.data, &mut out720);
    });
    report("multi-geometry old: 2x BGRA read-back + CPU convert", old);

    gpu.set_want_bgra(false);
    let new = measure(WARMUP, ITERS, || {
        let _ = gpu.compose_into(&ls, Vec::new(), false);
        let a = gpu
            .convert_nv12_for((1920, 1080), false)
            .expect("1080p geometry");
        let b = gpu
            .convert_nv12_for((1280, 720), false)
            .expect("720p geometry");
        assert_eq!(a.size(), (1920, 1080));
        assert_eq!(b.size(), (1280, 720));
    });
    report(
        "multi-geometry new: 1 compose + 2 pooled NV12 conversions",
        new,
    );
    report_speedup("multi-geometry", old.0, new.0);
}

// --------------------------------------------------------------- quality checks

/// The auxiliary projector crop is the full-canvas crop (up to the preview pass's one-pixel
/// sampling tolerance), and identity filters leave every pixel alone on both backends.
#[test]
#[ignore]
fn after_quality_checks() {
    // Identity filter chain: bit-identical to no filters.
    let frame = pattern(2560, 1440, 7);
    let scene = Scene {
        frames: vec![frame],
        transforms: vec![Transform::default()],
    };
    let none: Vec<GpuFilter> = Vec::new();
    let identity: Vec<GpuFilter> = (0..4)
        .map(|_| GpuFilter::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        })
        .collect();
    let none_ls = layers(&scene, &none);
    let identity_ls = layers(&scene, &identity);

    let mut gpu = gpu_renderer(2560, 1440);
    gpu.force_next_draw();
    let plain = gpu.compose_timed(&none_ls).frame;
    gpu.force_next_draw();
    let filtered = gpu.compose_timed(&identity_ls).frame;
    println!(
        "perf\tGPU identity bit-identical\t{}\tmax_delta={}",
        plain.data == filtered.data,
        max_delta(&plain.data, &filtered.data)
    );

    let (mut cpu, _) = Renderer::new(2560, 1440, false);
    cpu.force_next_draw();
    let plain = cpu.compose_timed(&none_ls).frame;
    cpu.force_next_draw();
    let filtered = cpu.compose_timed(&identity_ls).frame;
    println!(
        "perf\tCPU identity bit-identical\t{}\tmax_delta={}",
        plain.data == filtered.data,
        max_delta(&plain.data, &filtered.data)
    );

    // Culling: ten fully offscreen layers must not change the picture.
    let mut culled_scene = ten_layer_scene();
    for i in 0..10u32 {
        culled_scene.frames.push(pattern(1280, 720, 100 + i));
        culled_scene.transforms.push(Transform {
            x: -2200.0 - i as f32 * 20.0,
            y: -1000.0,
            ..Transform::default()
        });
    }
    let mut r = gpu_renderer(2560, 1440);
    let visible_scene = ten_layer_scene();
    let visible_ls = layers(&visible_scene, NO_FILTERS);
    let culled_ls = layers(&culled_scene, NO_FILTERS);
    r.force_next_draw();
    let only_visible = r.compose_timed(&visible_ls).frame;
    r.force_next_draw();
    let with_offscreen = r.compose_timed(&culled_ls).frame;
    println!(
        "perf\tculling keeps visible pixels\t{}\tmax_delta={}",
        only_visible.data == with_offscreen.data,
        max_delta(&only_visible.data, &with_offscreen.data)
    );
}
