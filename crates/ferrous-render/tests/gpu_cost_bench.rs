//! Per-pass GPU cost at 1080p, 1440p and 4K (ignored: needs a real GPU, takes a couple of minutes).
//!
//! Read-only measurement: no production code is changed and nothing is committed. It drives
//! [`GpuCompositor`] / [`Renderer`] directly with the same settings the engine uses, so each line is
//! one pipeline variant of a steady frame.
//!
//! ```text
//! cargo test -p ferrous-render --release --test gpu_cost_bench -- \
//!     --ignored --nocapture --test-threads=1
//! ```
//!
//! Reported per variant:
//! - `wall` median / p95 milliseconds per call (upload + submit + the previous frame's read-back
//!   with the pipelined path), i.e. what the render thread actually pays;
//! - `gpu` the composite render pass, from hardware timestamps (`last_gpu_ms`);
//! - `yuv` the NV12 output conversion passes together, from timestamps (`take_perf_ms`);
//! - `bytes` bytes per frame the variant moves to the CPU (analytic).
//!
//! A 4K BGRA canvas is 33.2 MB; the numbers make the copy budget obvious.

use std::time::Instant;

use ferrous_core::{Transform, VideoFrame};
use ferrous_render::filters::GpuFilter;
use ferrous_render::{GpuCompositor, Layer, Renderer};

const NO_FILTERS: &[GpuFilter] = &[];
const WARMUP: usize = 40;
const ITERS: usize = 160;

struct Scene {
    frames: Vec<VideoFrame>,
    transforms: Vec<Transform>,
}

fn pattern(width: u32, height: u32, seed: u32) -> VideoFrame {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    for (y, row) in data.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (x as u32, y as u32);
            let s = seed.wrapping_mul(2_654_435_761);
            px[0] = (x.wrapping_mul(3) ^ y.wrapping_mul(5) ^ s) as u8;
            px[1] = (x.wrapping_mul(7) ^ y.wrapping_mul(2) ^ (s >> 8)) as u8;
            px[2] = (x.wrapping_mul(5) ^ y.wrapping_mul(11) ^ (s >> 16)) as u8;
            px[3] = 255;
        }
    }
    VideoFrame::new(width, height, data)
}

/// Ten layers at `canvas`: one full-canvas picture (a capture stand-in) and nine 640x360 tiles.
fn ten_layer_scene(canvas: (u32, u32)) -> Scene {
    let mut scene = Scene {
        frames: vec![pattern(canvas.0, canvas.1, 1)],
        transforms: vec![Transform::default()],
    };
    for i in 0..9u32 {
        let (col, row) = (i % 3, i / 3);
        scene.frames.push(pattern(640, 360, 10 + i));
        scene.transforms.push(Transform {
            x: 40.0 + col as f32 * 200.0,
            y: 40.0 + row as f32 * 120.0,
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

fn median_p95(samples: &mut [f64]) -> (f64, f64) {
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

fn median_f32(samples: &mut [f32]) -> f32 {
    if samples.is_empty() {
        return f32::NAN;
    }
    samples.sort_by(f32::total_cmp);
    samples[samples.len() / 2]
}

#[derive(Clone, Copy)]
struct Variant {
    name: &'static str,
    bgra: bool,
    nv12: bool,
    /// `None` = canvas size; `Some` = a scaled conversion.
    nv12_size: Option<(u32, u32)>,
    preview: Option<u32>,
    filters: bool,
}

impl Variant {
    /// Bytes the CPU receives per frame.
    fn bytes(&self, canvas: (u32, u32)) -> u64 {
        let b = |w: u32, h: u32| u64::from(w) * u64::from(h);
        let mut n = 0;
        if self.bgra {
            n += b(canvas.0, canvas.1) * 4;
        }
        if self.nv12 {
            let (w, h) = self.nv12_size.unwrap_or(canvas);
            n += b(w & !1, h & !1) * 3 / 2;
        }
        if let Some(pw) = self.preview {
            let pw = pw.min(canvas.0);
            let ph = (u64::from(canvas.1) * u64::from(pw) / u64::from(canvas.0)) as u32;
            n += b(pw, ph) * 4;
        }
        n
    }
}

fn filter_chain() -> Vec<GpuFilter> {
    vec![
        GpuFilter::ColorCorrection {
            gamma: 0.02,
            contrast: 0.1,
            brightness: 0.0,
            saturation: 0.2,
            hue_shift: 0.0,
            opacity: 1.0,
        },
        GpuFilter::Scroll { dx: 3.0, dy: -2.0 },
        GpuFilter::ColorCorrection {
            gamma: -0.02,
            contrast: 0.0,
            brightness: 0.01,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        },
    ]
}

fn run_variant(canvas: (u32, u32), scene: &Scene, v: Variant) {
    let filters = if v.filters {
        filter_chain()
    } else {
        Vec::new()
    };
    let ls = layers(scene, &filters);
    let mut gpu = GpuCompositor::new(canvas.0, canvas.1).expect("a GPU compositor");
    gpu.set_timings(true);
    gpu.set_want_bgra(v.bgra);
    gpu.set_preview_width(v.preview);
    match v.nv12_size {
        Some((w, h)) => gpu.set_nv12_size(w, h),
        None => gpu.clear_nv12_size(),
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut walls = Vec::with_capacity(WARMUP + ITERS);
    let mut pass_ms = Vec::new();
    let mut yuv_ms = Vec::new();
    for i in 0..(WARMUP + ITERS) {
        let t = Instant::now();
        let (frame, _) = gpu.compose_pipelined(&ls, std::mem::take(&mut buf), v.nv12);
        walls.push(t.elapsed().as_secs_f64() * 1000.0);
        let (p, y) = gpu.take_perf_ms();
        if i >= WARMUP {
            if let Some(p) = p {
                pass_ms.push(p);
            }
            if let Some(y) = y {
                yuv_ms.push(y);
            }
        }
        let _ = gpu.take_preview();
        if v.bgra {
            // The read-back buffer is ours again (nothing else holds the output frame), so the next
            // frame reuses the allocation exactly as the engine's FramePool does.
            if let Ok(v) = std::sync::Arc::try_unwrap(frame.data) {
                buf = v;
            }
        }
    }
    let (median, p95) = median_p95(&mut walls[WARMUP..]);
    println!(
        "cost\t{}x{}\t{}\twall_median_ms={median:.3}\twall_p95_ms={p95:.3}\tgpu_pass_ms={:.3}\tyuv_ms={:.3}\tbytes_per_frame={}",
        canvas.0,
        canvas.1,
        v.name,
        median_f32(&mut pass_ms),
        median_f32(&mut yuv_ms),
        v.bytes(canvas),
    );
}

/// The steady-frame variants the engine actually selects, at each resolution.
#[test]
#[ignore]
fn pass_cost_by_resolution() {
    for canvas in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let scene = ten_layer_scene(canvas);
        let variants = [
            Variant {
                name: "composite only (no read-back)",
                bgra: false,
                nv12: false,
                nv12_size: None,
                preview: None,
                filters: false,
            },
            Variant {
                name: "bgra read-back",
                bgra: true,
                nv12: false,
                nv12_size: None,
                preview: None,
                filters: false,
            },
            Variant {
                name: "nv12 at canvas",
                bgra: false,
                nv12: true,
                nv12_size: None,
                preview: None,
                filters: false,
            },
            Variant {
                name: "nv12 scaled to 1080p",
                bgra: false,
                nv12: true,
                nv12_size: Some((1920, 1080)),
                preview: None,
                filters: false,
            },
            Variant {
                name: "nv12 scaled to 720p",
                bgra: false,
                nv12: true,
                nv12_size: Some((1280, 720)),
                preview: None,
                filters: false,
            },
            Variant {
                name: "preview 1280 only",
                bgra: false,
                nv12: false,
                nv12_size: None,
                preview: Some(1280),
                filters: false,
            },
            Variant {
                name: "preview 1280 + nv12 canvas",
                bgra: false,
                nv12: true,
                nv12_size: None,
                preview: Some(1280),
                filters: false,
            },
            Variant {
                name: "preview 1280 + bgra (ffmpeg outputs)",
                bgra: true,
                nv12: false,
                nv12_size: None,
                preview: Some(1280),
                filters: false,
            },
            Variant {
                name: "composite + 3 gpu filters",
                bgra: false,
                nv12: false,
                nv12_size: None,
                preview: None,
                filters: true,
            },
        ];
        for v in variants {
            run_variant(canvas, &scene, v);
        }
    }
}

/// How the composite pass itself scales: 1 layer against 10, per resolution.
#[test]
#[ignore]
fn composite_scales_with_layers() {
    for canvas in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let full = ten_layer_scene(canvas);
        for count in [1usize, 10] {
            let scene = Scene {
                frames: full.frames[..count].to_vec(),
                transforms: full.transforms[..count].to_vec(),
            };
            let ls = layers(&scene, NO_FILTERS);
            let mut gpu = GpuCompositor::new(canvas.0, canvas.1).expect("a GPU compositor");
            gpu.set_timings(true);
            gpu.set_want_bgra(false);
            let mut walls = Vec::new();
            let mut passes = Vec::new();
            for i in 0..(WARMUP + ITERS) {
                let t = Instant::now();
                let _ = gpu.compose_pipelined(&ls, Vec::new(), false);
                walls.push(t.elapsed().as_secs_f64() * 1000.0);
                if i >= WARMUP {
                    if let Some(p) = gpu.last_gpu_ms() {
                        passes.push(p);
                    }
                }
                let _ = gpu.take_preview();
            }
            let (median, p95) = median_p95(&mut walls[WARMUP..]);
            println!(
                "cost\t{}x{}\tcomposite, {count} layer(s)\twall_median_ms={median:.3}\twall_p95_ms={p95:.3}\tgpu_pass_ms={:.3}\tyuv_ms=0\tbytes_per_frame=0",
                canvas.0,
                canvas.1,
                median_f32(&mut passes),
            );
        }
    }
}

/// What an in-process NVENC session adds to the render thread: one canvas -> encoder-slot texture
/// copy per encoder per frame, on the compositor's own queue (`feed_encoders`). The encode itself
/// runs on the encoder thread; this is the render-thread half.
///
/// Paced at 60 fps so the encoder keeps up and every frame really gets its copy.
#[test]
#[ignore]
fn encoder_handoff_cost() {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Multipass, Rate, Tuning};
    for canvas in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let scene = ten_layer_scene(canvas);
        let ls = layers(&scene, NO_FILTERS);
        let mut gpu = GpuCompositor::new(canvas.0, canvas.1).expect("a GPU compositor");
        gpu.set_want_bgra(false);
        let config = Config {
            codec: Codec::H264,
            input: canvas,
            output: canvas,
            fps: 60,
            rate: Rate::Cbr(6000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead_depth: 0,
            aq: true,
            aq_strength: 8,
            multipass: Multipass::Off,
            bframes: 2,
            b_ref: false,
            tuning: Tuning::Hq,
        };
        let mut attached = 0usize;
        // Baseline, one encoder, two encoders.
        for count in 0..3usize {
            while attached < count {
                let sink: ferrous_render::ferrous_nvenc::Sink = Box::new(|_| true);
                match gpu.add_encoder(config.clone(), sink) {
                    Ok(_) => attached += 1,
                    Err(e) => {
                        println!("note\tencoder handoff at {canvas:?} skipped: {e}");
                        return;
                    }
                }
            }
            let mut walls = Vec::new();
            let mut pts = 0u64;
            for i in 0..(WARMUP + ITERS) {
                pts += 1;
                gpu.set_encode_pts((count > 0).then_some(pts));
                let t = Instant::now();
                let _ = gpu.compose_pipelined(&ls, Vec::new(), false);
                walls.push(t.elapsed().as_secs_f64() * 1000.0);
                if i >= WARMUP {
                    // Pace to 60 fps so no encoder slot is skipped.
                    let spare = 16.6 - walls.last().copied().unwrap_or(0.0);
                    if spare > 0.0 {
                        std::thread::sleep(std::time::Duration::from_secs_f64(spare / 1000.0));
                    }
                }
                let _ = gpu.take_preview();
            }
            let (median, p95) = median_p95(&mut walls[WARMUP..]);
            println!(
                "cost\t{}x{}\tencoder handoff, {count} encoder(s)\twall_median_ms={median:.3}\twall_p95_ms={p95:.3}\tgpu_pass_ms={:.3}\tyuv_ms=0\tbytes_per_frame=0",
                canvas.0,
                canvas.1,
                gpu.last_gpu_ms().unwrap_or(f32::NAN),
            );
        }
    }
}

/// Auxiliary pictures: a multiview thumbnail (360 wide) and a source projector (800x600), as the
/// engine draws them now (compose + a small read-back, no full BGRA frame on the CPU).
#[test]
#[ignore]
fn auxiliary_picture_cost() {
    for canvas in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let scene = ten_layer_scene(canvas);
        let ls = layers(&scene, NO_FILTERS);
        let (mut r, err) = Renderer::new(canvas.0, canvas.1, true);
        assert!(r.is_gpu(), "these probes need the GPU path ({err:?})");
        r.set_timings(true);
        for (name, out) in [
            (
                "multiview 360",
                ferrous_render::preview_size(canvas.0, canvas.1, 360),
            ),
            ("projector 800x600", (800u32, 600u32)),
        ] {
            let mut walls = Vec::new();
            for i in 0..(WARMUP + ITERS) {
                let t = Instant::now();
                let _ = r
                    .compose_auxiliary_preview(&ls, out, None)
                    .expect("an auxiliary preview");
                walls.push(t.elapsed().as_secs_f64() * 1000.0);
                if i >= WARMUP {
                    // nothing else to sample: the pass timing of an auxiliary compose is not exposed
                }
            }
            let (median, p95) = median_p95(&mut walls[WARMUP..]);
            println!(
                "cost\t{}x{}\t{}\twall_median_ms={median:.3}\twall_p95_ms={p95:.3}\tgpu_pass_ms=nan\tyuv_ms=nan\tbytes_per_frame={}",
                canvas.0,
                canvas.1,
                name,
                u64::from(out.0) * u64::from(out.1) * 4,
            );
        }
    }
}
