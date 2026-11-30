use super::*;
use ferrous_core::Transform;

fn gpu(w: u32, h: u32) -> Option<GpuCompositor> {
    test_compositor(w, h)
}

fn scene() -> Vec<VideoFrame> {
    let mut a = vec![0u8; 64 * 48 * 4];
    for (i, px) in a.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % 64, i / 64);
        px.copy_from_slice(&[(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]);
    }
    vec![VideoFrame::new(64, 48, a), VideoFrame::solid(64, 48, [10, 200, 90, 255])]
}

fn layer(f: &VideoFrame) -> Layer<'_> {
    Layer { frame: f, transform: Transform::default(), filters: &[] }
}

#[test]
fn nv12_matches_a_reference_conversion() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let out = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    let nv12 = out.nv12.expect("nv12 requested");
    assert_eq!(nv12.len(), 64 * 48 * 3 / 2);
    let bgra = &out.data;
    let mut worst = 0i32;
    for y in 0..48usize {
        for x in 0..64usize {
            let i = (y * 64 + x) * 4;
            let (b, gg, r) = (bgra[i] as f32 / 255.0, bgra[i + 1] as f32 / 255.0, bgra[i + 2] as f32 / 255.0);
            let want = 16.0 + 219.0 * (0.2126 * r + 0.7152 * gg + 0.0722 * b);
            worst = worst.max((nv12[y * 64 + x] as f32 - want).abs().round() as i32);
        }
    }
    assert!(worst <= 2, "luma off by {worst}");
    // Chroma of a 2x2 block: the average colour, converted.
    let (mut cb_worst, mut cr_worst) = (0i32, 0i32);
    for by in 0..24usize {
        for bx in 0..32usize {
            let (mut r, mut gg, mut b) = (0.0, 0.0, 0.0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let i = ((by * 2 + dy) * 64 + bx * 2 + dx) * 4;
                b += bgra[i] as f32 / 255.0 / 4.0;
                gg += bgra[i + 1] as f32 / 255.0 / 4.0;
                r += bgra[i + 2] as f32 / 255.0 / 4.0;
            }
            let y = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
            let (cb, cr) = (128.0 + 224.0 * (b - y) / 1.8556, 128.0 + 224.0 * (r - y) / 1.5748);
            let o = 64 * 48 + (by * 32 + bx) * 2;
            cb_worst = cb_worst.max((nv12[o] as f32 - cb).abs().round() as i32);
            cr_worst = cr_worst.max((nv12[o + 1] as f32 - cr).abs().round() as i32);
        }
    }
    assert!(cb_worst <= 3 && cr_worst <= 3, "chroma off by {cb_worst}/{cr_worst}");
}

#[test]
fn pipelined_frames_arrive_one_call_late_and_in_order() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    // First call primes the pipeline and returns its own picture.
    let (f0, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
    assert!(current);
    assert_eq!(&f0.data[..4], &frames[0].data[..4]);
    // Then each call returns the previous call's picture.
    let (f1, current) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
    assert!(!current);
    assert_eq!(&f1.data[..4], &frames[0].data[..4], "still the first scene");
    let (f2, _) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
    assert_eq!(&f2.data[..4], &[10, 200, 90, 255], "the second scene arrives a call later");
    // Leaving the pipeline gives a synchronous, current result again.
    let f3 = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(&f3.data[..4], &frames[0].data[..4]);
}

#[test]
fn pipelined_and_synchronous_output_agree() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let sync = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    g.discard_pending();
    let (piped, _) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(sync.data, piped.data);
}

/// Shrinking must average the source, not skip over it: 1-pixel white lines every 4th pixel,
/// drawn at a quarter size, should come out as about 25% grey (bilinear alone lands between the
/// lines and gives black).
#[test]
fn downscaling_averages_instead_of_skipping_pixels() {
    let Some(mut g) = gpu(64, 64) else { return };
    let mut src = vec![0u8; 256 * 256 * 4];
    for (i, px) in src.chunks_exact_mut(4).enumerate() {
        let v = if (i % 256) % 4 == 0 { 255 } else { 0 };
        px.copy_from_slice(&[v, v, v, 255]);
    }
    let f = VideoFrame::new(256, 256, src);
    let tf = Transform { scale_x: 0.25, scale_y: 0.25, ..Transform::default() };
    let out = g.compose_into(&[Layer { frame: &f, transform: tf, filters: &[] }], Vec::new(), false);
    let inner: Vec<u8> =
        out.data.chunks_exact(4).enumerate().filter(|(i, _)| (4..60).contains(&(i % 64)) && (4..60).contains(&(i / 64))).map(|(_, p)| p[0]).collect();
    let mean = inner.iter().map(|&v| v as f32).sum::<f32>() / inner.len() as f32;
    let worst = inner.iter().map(|&v| (v as f32 - 64.0).abs()).fold(0.0, f32::max);
    assert!((mean - 64.0).abs() < 8.0, "mean {mean}, expected ~64");
    assert!(worst < 24.0, "pixels vary by {worst} from the average: the lines were skipped, not averaged");
}

/// 1:1 and upscaled layers must keep the plain single-sample path (and so the CPU compositor's result).
#[test]
fn unscaled_layers_are_not_blurred() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let a = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(&a.data[..4], &frames[0].data[..4]);
    assert_eq!(a.data, frames[0].data, "a 1:1 layer changed");
}

// ---- GPU video filters against their CPU reference ----

fn varied(w: u32, h: u32) -> VideoFrame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // A green-screen block, skin-ish tones, gradients, and a range of alpha.
            let green = x < w / 3 && y < h / 2;
            let (b, g, r) = if green { (30, 200, 40) } else { ((x * 255 / w) as u8, (y * 255 / h) as u8, ((x + y) * 3 % 256) as u8) };
            d[i..i + 4].copy_from_slice(&[b, g, r, 255 - (x * 2 % 90) as u8]);
        }
    }
    VideoFrame::new(w, h, d)
}

/// GPU-filtered composite vs the CPU filters composited on the CPU. Differences should be rounding only.
fn check_filters(plan: Vec<crate::filters::GpuFilter>, tolerance: i32) {
    let Some(mut g) = gpu(96, 64) else { return };
    let adapter = g.adapter_name().to_string();
    let f = varied(96, 64);
    let on_gpu = g.compose_into(&[Layer { frame: &f, transform: Transform::default(), filters: &plan }], Vec::new(), false);
    let baked = crate::filters::apply_plan_cpu(&f, &plan);
    let on_cpu = crate::Compositor::new(96, 64).compose(&[Layer { frame: &baked, transform: Transform::default(), filters: &[] }]);
    let worst = on_gpu.data.iter().zip(on_cpu.data.iter()).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
    if worst > tolerance {
        dump_mismatch("filters", &on_gpu, &on_cpu);
    }
    assert!(worst <= tolerance, "GPU ({adapter}) and CPU filters differ by {worst} (allowed {tolerance})");
    assert_ne!(on_gpu.data, g.compose_into(&[layer(&f)], Vec::new(), false).data, "the filter changed nothing");
}

use crate::filters::GpuFilter;

#[test]
fn gpu_chroma_key_matches_cpu() {
    check_filters(vec![GpuFilter::ChromaKey { key_rgb: [0, 255, 0], similarity: 400, smoothness: 80, spill: 100 }], 4);
}

#[test]
fn gpu_color_correction_matches_cpu() {
    check_filters(vec![GpuFilter::ColorCorrection { gamma: 0.3, contrast: 0.2, brightness: 0.1, saturation: 0.4, hue_shift: 40.0, opacity: 0.8 }], 4);
    check_filters(vec![GpuFilter::ColorCorrection { gamma: -0.5, contrast: -0.3, brightness: -0.1, saturation: -0.6, hue_shift: 0.0, opacity: 1.0 }], 4);
}

#[test]
fn gpu_scroll_matches_cpu() {
    // A pure pixel shuffle: the only difference is the compositors' own alpha-blend rounding (1).
    check_filters(vec![GpuFilter::Scroll { dx: 7.0, dy: -5.0 }], 1);
    check_filters(vec![GpuFilter::Scroll { dx: 200.0, dy: 130.4 }], 1); // more than a frame: wraps
}

#[test]
fn gpu_lut_matches_cpu() {
    // A 3x3x3 cube that tints and swaps channels, so any axis mix-up shows.
    let mut text = String::from("LUT_3D_SIZE 3\n");
    for b in 0..3 {
        for g in 0..3 {
            for r in 0..3 {
                let (r, g, b) = (r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0);
                text.push_str(&format!("{} {} {}\n", (g * 0.8 + 0.1).min(1.0), (b * 0.9).min(1.0), (r * 0.5 + 0.3).min(1.0)));
            }
        }
    }
    let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
    check_filters(vec![GpuFilter::Lut { lut, amount: 0.7 }], 4);
}

#[test]
fn gpu_background_mask_matches_cpu() {
    let n = ferrous_matte::SIZE;
    let cells: Vec<f32> = (0..n * n).map(|i| ((i % n) as f32 / n as f32 * 0.7 + (i / n) as f32 / n as f32 * 0.3).min(1.0)).collect();
    let mask = Arc::new(crate::matte::Mask { cells, version: 3 });
    check_filters(vec![GpuFilter::Matte { mask, threshold: 0.5, softness: 0.2 }], 4);
}

#[test]
fn gpu_filter_chains_run_in_order() {
    let chain = vec![
        GpuFilter::ChromaKey { key_rgb: [0, 255, 0], similarity: 400, smoothness: 80, spill: 100 },
        GpuFilter::ColorCorrection { gamma: 0.2, contrast: 0.1, brightness: 0.05, saturation: 0.3, hue_shift: 25.0, opacity: 0.9 },
        GpuFilter::Scroll { dx: 11.0, dy: 3.0 },
    ];
    check_filters(chain.clone(), 5);
    let mut reversed = chain;
    reversed.reverse();
    // Scrolling first moves the wrap seam under the chroma key: there a one-level sampling
    // difference between the GPU and CPU scroll crosses the key's soft edge and grows to ~10 on
    // some GPUs (measured 10 on an RTX 4070 Ti SUPER, forward chain 3). The order is what this
    // tests; a wrong order differs by far more than this.
    check_filters(reversed, 12);
}

#[test]
fn filtered_layers_do_not_disturb_unfiltered_ones() {
    let Some(mut g) = gpu(96, 64) else { return };
    let f = varied(96, 64);
    let plain = g.compose_into(&[layer(&f)], Vec::new(), false);
    let plan = [GpuFilter::Scroll { dx: 5.0, dy: 0.0 }];
    // Same frame drawn twice, once filtered: the unfiltered copy must be untouched, and repeated
    // composition (texture reuse) must give the same result each time.
    for _ in 0..3 {
        let mixed = g.compose_into(
            &[layer(&f), Layer { frame: &f, transform: Transform { x: 0.0, y: 0.0, scale_x: 0.5, scale_y: 0.5, ..Transform::default() }, filters: &plan }],
            Vec::new(),
            false,
        );
        assert_eq!(
            &mixed.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
            &plain.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
            "bottom rows come only from the unfiltered layer"
        );
    }
}
