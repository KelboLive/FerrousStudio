//! OBS-inspired rendering changes: before/after benchmark harness.
//!
//! Ignored integration tests; run them explicitly with
//!
//! ```text
//! cargo test -p ferrous-render --release --test perf_obs -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Every test composes deterministic, procedurally generated frames with `std::time::Instant`,
//! 50 warmup iterations and 100 measured ones (a few second-stage measurements use 20/50). No
//! display, no capture device, no network. `compose()` on a `Renderer` is memoised, so each
//! iteration calls `force_next_draw()` to measure the drawing path rather than a memo hit.
//!
//! Output is one `perf<TAB>name<TAB>median_ms<TAB>p95_ms` line per measured path, easy to paste
//! into the table in `docs/OBS-WINS.md`.

use std::time::Instant;

use ferrous_core::{Transform, TransitionKind, VideoFrame};
use ferrous_render::filters::GpuFilter;
use ferrous_render::transitions::{self, Scratch};
use ferrous_render::{preview_rgba, Compositor, FramePool, Layer, Renderer};

const NO_FILTERS: &[GpuFilter] = &[];

const WARMUP: usize = 50;
const ITERS: usize = 100;

/// (median, p95) of `iters` calls to `f`, in milliseconds.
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
    // Nearest-rank p95.
    let idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    (median, samples[idx])
}

fn report(name: &str, (median, p95): (f64, f64)) {
    println!("perf\t{name}\tmedian_ms={median:.3}\tp95_ms={p95:.3}");
}

/// A deterministic BGRA frame. Integer arithmetic only, so every run makes the same pixels.
fn pattern(width: u32, height: u32, seed: u32) -> VideoFrame {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    for (y, row) in data.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = x as u32;
            let y = y as u32;
            let s = seed.wrapping_mul(2_654_435_761);
            px[0] = (x.wrapping_mul(3) ^ y.wrapping_mul(5) ^ s) as u8; // B
            px[1] = (x.wrapping_mul(7) ^ y.wrapping_mul(2) ^ (s >> 8)) as u8; // G
            px[2] = (x.wrapping_mul(5) ^ y.wrapping_mul(11) ^ (s >> 16)) as u8; // R
            px[3] = 255;
        }
    }
    VideoFrame::new(width, height, data)
}

/// 2560x1440 background plus nine 640x360 overlays on a 3x3 grid: ten visible layers.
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

/// The ten visible layers plus ten 1280x720 layers entirely left of / above the canvas. A
/// half-canvas layer is expensive enough that failing to cull ten of them would be obvious.
fn twenty_layer_scene() -> Scene {
    let mut scene = ten_layer_scene();
    for i in 0..10u32 {
        scene.frames.push(pattern(1280, 720, 100 + i));
        scene.transforms.push(Transform {
            x: -2200.0 - i as f32 * 20.0,
            y: -1000.0,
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
        "the GPU renderer was not available ({err:?}); these numbers would be CPU numbers"
    );
    println!("perf\tadapter\t{}\t{}", r.describe(), std::env::consts::OS);
    r
}

fn bench_scene(r: &mut Renderer, scene: &Scene, filters: &[GpuFilter]) -> (f64, f64) {
    let ls = layers(scene, filters);
    measure(WARMUP, ITERS, || {
        r.force_next_draw();
        let _ = r.compose_timed(&ls);
    })
}

// --------------------------------------------------------------- composition

/// 1440p, ten visible layers, GPU, with the default BGRA read-back and with none.
#[test]
#[ignore]
fn bench_1440p_10_layers_gpu() {
    let scene = ten_layer_scene();
    let mut r = gpu_renderer(2560, 1440);
    report(
        "1440p/10 layers GPU + BGRA readback",
        bench_scene(&mut r, &scene, NO_FILTERS),
    );

    r.set_bgra(false);
    report(
        "1440p/10 layers GPU only (no readback)",
        bench_scene(&mut r, &scene, NO_FILTERS),
    );
}

/// 1440p, twenty layers of which ten are fully offscreen (culling change). The all-visible
/// twenty-layer case is measured too, so the culling delta has a reference.
#[test]
#[ignore]
fn bench_1440p_20_layers_10_offscreen() {
    let scene = twenty_layer_scene();
    let mut r = gpu_renderer(2560, 1440);

    report(
        "1440p/20 layers (10 offscreen) GPU + BGRA readback",
        bench_scene(&mut r, &scene, NO_FILTERS),
    );

    r.set_bgra(false);
    report(
        "1440p/20 layers (10 offscreen) GPU only",
        bench_scene(&mut r, &scene, NO_FILTERS),
    );

    // Same twenty layers, every one on canvas: how much the offscreen ten would cost uncullled.
    let mut visible = ten_layer_scene();
    for i in 0..10u32 {
        visible.frames.push(pattern(1280, 720, 100 + i));
        visible.transforms.push(Transform {
            x: 40.0 + (i % 5) as f32 * 510.0,
            y: 980.0 + (i / 5) as f32 * 230.0,
            scale_x: 0.38,
            scale_y: 0.3,
            ..Transform::default()
        });
    }
    report(
        "1440p/20 layers (all visible) GPU only",
        bench_scene(&mut r, &visible, NO_FILTERS),
    );
}

// ------------------------------------------------------------------- filters

fn contract_filter() -> GpuFilter {
    // gamma/contrast/saturation are deltas in this model: 0.0 is neutral (see
    // `GpuFilter::is_identity`). 1.0 here would be a real brighten/contrast/saturation change.
    GpuFilter::ColorCorrection {
        gamma: 0.0,
        contrast: 0.0,
        brightness: 0.0,
        saturation: 0.0,
        hue_shift: 0.0,
        opacity: 1.0,
    }
}

fn real_color_filter() -> GpuFilter {
    GpuFilter::ColorCorrection {
        gamma: 0.2,
        contrast: 0.1,
        brightness: 0.05,
        saturation: 0.3,
        hue_shift: 25.0,
        opacity: 0.9,
    }
}

/// One full-canvas 1440p layer: no filters, four identity filters, or one real colour filter.
/// The GPU runs every step as a pass over the source texture; the CPU bakes each step.
#[test]
#[ignore]
fn bench_4_filter_chain_identity_vs_real() {
    let frame = pattern(2560, 1440, 7);
    let scene = Scene {
        frames: vec![frame],
        transforms: vec![Transform::default()],
    };
    let none: Vec<GpuFilter> = Vec::new();
    let identity: Vec<GpuFilter> = (0..4).map(|_| contract_filter()).collect();
    let real: Vec<GpuFilter> = vec![real_color_filter()];

    let mut gpu = gpu_renderer(2560, 1440);
    report(
        "1440p/1 layer GPU, no filters",
        bench_scene(&mut gpu, &scene, &none),
    );
    report(
        "1440p/1 layer GPU, 4 identity filters",
        bench_scene(&mut gpu, &scene, &identity),
    );
    report(
        "1440p/1 layer GPU, 1 real colour filter",
        bench_scene(&mut gpu, &scene, &real),
    );

    // Without the 14 MB read-back, the filter passes themselves are visible.
    gpu.set_bgra(false);
    report(
        "1440p/1 layer GPU only, no filters",
        bench_scene(&mut gpu, &scene, &none),
    );
    report(
        "1440p/1 layer GPU only, 4 identity filters",
        bench_scene(&mut gpu, &scene, &identity),
    );
    report(
        "1440p/1 layer GPU only, 1 real colour filter",
        bench_scene(&mut gpu, &scene, &real),
    );

    let (mut cpu, _) = Renderer::new(2560, 1440, false);
    println!("perf\tadapter\t{}\tCPU", cpu.describe());
    report(
        "1440p/1 layer CPU, no filters",
        bench_scene(&mut cpu, &scene, &none),
    );
    report(
        "1440p/1 layer CPU, 4 identity filters",
        bench_scene(&mut cpu, &scene, &identity),
    );
    report(
        "1440p/1 layer CPU, 1 real colour filter",
        bench_scene(&mut cpu, &scene, &real),
    );
}

// --------------------------------------------------------------- transitions

/// 1440p fade and "clock" luma wipe through `apply_reusing`, the engine's steady-state path: the
/// scratch buffer is reused and the luma map is resolved once (as the engine does at transition
/// start) instead of looked up per frame.
#[test]
#[ignore]
fn bench_transitions_1440p() {
    let a = pattern(2560, 1440, 21);
    let b = pattern(2560, 1440, 22);
    let p = 0.37;
    let fade = TransitionKind::Fade;
    let luma = TransitionKind::Luma {
        wipe: "clock".into(),
        image: None,
        softness: 0.15,
        invert: false,
    };
    let map = transitions::luma_map("clock", None, a.width, a.height);

    let mut fade_scratch: Scratch = None;
    report(
        "1440p fade (reused scratch)",
        measure(WARMUP, ITERS, || {
            let _ = transitions::apply_reusing(&fade, &a, &b, p, None, &mut fade_scratch);
        }),
    );

    let mut luma_scratch: Scratch = None;
    report(
        "1440p luma wipe clock (cached map, reused scratch)",
        measure(WARMUP, ITERS, || {
            let _ = transitions::apply_reusing(
                &luma,
                &a,
                &b,
                p,
                Some(map.as_slice()),
                &mut luma_scratch,
            );
        }),
    );

    // Cold per-frame path: allocates the output and looks the map up every frame.
    report(
        "1440p luma wipe clock (cold apply per frame)",
        measure(20, 50, || {
            let _ = transitions::apply(&luma, &a, &b, p);
        }),
    );
}

// ------------------------------------------------------- multiview / projector

/// Multiview path at the base commit: compose the full 1440p scene (BGRA read-back, which the CPU
/// preview needs), then `preview_rgba(..., 360)` on the render thread.
#[test]
#[ignore]
fn bench_multiview_path() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut r = gpu_renderer(2560, 1440);
    r.set_bgra(true);

    report(
        "multiview 1440p compose + preview_rgba(360)",
        measure(WARMUP, ITERS, || {
            r.force_next_draw();
            let composed = r.compose_timed(&ls);
            let _ = preview_rgba(&composed.frame, 360);
        }),
    );

    // The preview half on its own, against one already-composed frame.
    r.force_next_draw();
    let frame = r.compose_timed(&ls).frame;
    report(
        "preview_rgba(360) from 1440p alone",
        measure(WARMUP, ITERS, || {
            let _ = preview_rgba(&frame, 360);
        }),
    );
}

/// Copies a full BGRA frame to RGBA in whole rows, exactly like the source projector's conversion
/// at the base commit.
fn bgra_to_rgba_rows(frame: &VideoFrame) -> Vec<u8> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let row = w * 4;
    let mut rgba = vec![0u8; row * h];
    for (y, dst) in rgba.chunks_exact_mut(row).enumerate() {
        let src = &frame.data[y * row..][..row];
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

/// Source-projector path at the base commit: full 1440p compose plus a full-frame BGRA->RGBA row
/// conversion (the projector then slices out the watched item).
#[test]
#[ignore]
fn bench_source_projector_path() {
    let scene = ten_layer_scene();
    let ls = layers(&scene, NO_FILTERS);
    let mut r = gpu_renderer(2560, 1440);
    r.set_bgra(true);

    report(
        "projector 1440p compose + BGRA->RGBA rows",
        measure(WARMUP, ITERS, || {
            r.force_next_draw();
            let composed = r.compose_timed(&ls);
            let _ = bgra_to_rgba_rows(&composed.frame);
        }),
    );

    r.force_next_draw();
    let frame = r.compose_timed(&ls).frame;
    report(
        "BGRA->RGBA rows from one 1440p frame",
        measure(20, 50, || {
            let _ = bgra_to_rgba_rows(&frame);
        }),
    );
}

// ------------------------------------------------------- timestamps / timings

/// GPU pass timings: the composition cost with the timestamp path on versus off. At the base
/// commit the query resolve, buffer copy and map always happen; the branch gates them on
/// `FERROUS_GPU_STATS` / `FERROUS_PERF_LOG` (or `GpuCompositor::set_timings`).
///
/// The environment is read once per process, so run this test twice:
///   cargo test ... --test perf_obs -- --ignored --nocapture --exact bench_timestamp_gating
///   $env:FERROUS_GPU_STATS=1; cargo test ... (same)
#[test]
#[ignore]
fn bench_timestamp_gating() {
    let scene = ten_layer_scene();
    let mut r = gpu_renderer(2560, 1440);
    // Measure the drawing/submit path, not the 14 MB read-back.
    r.set_bgra(false);
    let stats = std::env::var_os("FERROUS_GPU_STATS").is_some();
    println!(
        "perf\ttimestamp mode\t{}",
        if stats {
            "FERROUS_GPU_STATS=set"
        } else {
            "FERROUS_GPU_STATS=unset"
        }
    );
    let ls = layers(&scene, NO_FILTERS);
    // Timestamps resolve with the frame that is read back, so check after a few frames rather than
    // on the very first composition (where the result may still be pending).
    for _ in 0..3 {
        r.force_next_draw();
        let _ = r.compose_timed(&ls);
    }
    let reports_gpu_ms = {
        r.force_next_draw();
        r.compose_timed(&ls).gpu_total_ms.is_some()
    };
    println!(
        "perf\tgpu_total_ms reported\t{}",
        if reports_gpu_ms { "yes" } else { "no" }
    );
    let result = measure(WARMUP, ITERS, || {
        r.force_next_draw();
        let _ = r.compose_timed(&ls);
    });
    report("1440p/10 layers GPU, timestamp path", result);
}

// --------------------------------------------------------------- nested plan

/// Single-item nested scene, CPU (the nested transparent path is CPU): bounded to the area the
/// parent shows (1280x720) versus the full 2560x1440 canvas, including the parent draw of the
/// nested result. Both produce the same 1280x720 picture at (640, 360); the bounded path composes
/// on a quarter-size canvas and hands the parent an un-scaled 1280x720 frame, while the full path
/// fills the whole nested canvas and hands the parent a 2560x1440 frame to shrink again.
#[test]
#[ignore]
fn bench_nested_single_item_bounded_vs_full() {
    let frame = pattern(2560, 1440, 30);
    let full_layer = [Layer {
        frame: &frame,
        transform: Transform {
            x: 640.0,
            y: 360.0,
            scale_x: 0.5,
            scale_y: 0.5,
            ..Transform::default()
        },
        filters: NO_FILTERS,
    }];
    let bounded_layer = [Layer {
        frame: &frame,
        transform: Transform {
            scale_x: 0.5,
            scale_y: 0.5,
            ..Transform::default()
        },
        filters: NO_FILTERS,
    }];

    let parent = Compositor::new(2560, 1440);
    let nested_full = Compositor::new(2560, 1440);
    let nested_bounded = Compositor::new(1280, 720);
    let mut pool = FramePool::default();
    println!("perf\tadapter\tCPU");

    report(
        "nested single item, full 1440p canvas + parent draw (CPU)",
        measure(WARMUP, ITERS, || {
            let (nested, _) = nested_full.compose_timed_with(&full_layer, &mut pool);
            let drawn = [Layer {
                frame: &nested,
                transform: Transform {
                    x: 640.0,
                    y: 360.0,
                    scale_x: 0.5,
                    scale_y: 0.5,
                    ..Transform::default()
                },
                filters: NO_FILTERS,
            }];
            let _ = parent.compose_timed_with(&drawn, &mut pool);
        }),
    );
    report(
        "nested single item, bounded 1280x720 canvas + parent draw (CPU)",
        measure(WARMUP, ITERS, || {
            let (nested, _) = nested_bounded.compose_timed_with(&bounded_layer, &mut pool);
            let drawn = [Layer {
                frame: &nested,
                transform: Transform {
                    x: 640.0,
                    y: 360.0,
                    ..Transform::default()
                },
                filters: NO_FILTERS,
            }];
            let _ = parent.compose_timed_with(&drawn, &mut pool);
        }),
    );
}
