//! AUDIT-VRAM's cycle harness: what each churn class leaves behind, in dedicated VRAM.
//!
//! ```text
//! cargo run -p ferrous-render --example vram_cycles            # the cheap classes, 50 cycles each
//! cargo run -p ferrous-render --example vram_cycles -- 20      # fewer cycles
//! $env:AUDIT_ENCODERS=1; cargo run -p ferrous-render --example vram_cycles   # + NVENC start/stop
//! ```
//!
//! Every class is measured the same way: warm up, compose (which reads a frame back, so the GPU has
//! finished), then take **two** numbers, run N cycles, compose, take them again:
//!
//! * the compositor's own **gauge** (`PipelineCounters::vram_bytes`: encoder slots + NVENC NV12 pool +
//!   spare pools + canvas targets + prefix/filter caches) - object-level, so it is the leak number;
//! * the **process's** dedicated VRAM (`process_usage`, DXGI local segment). It counts committed
//!   heaps, so it does not fall when a texture is freed into the allocator - read it as "what the
//!   driver keeps", not "what the app holds".
//!
//! No window, no app: the compositor draws offscreen. Dev profile is fine (this measures allocations,
//! not speed).

use ferrous_core::{Transform, VideoFrame};
use ferrous_render::{CanvasTarget, Layer, Renderer};

/// Builds a BGRA frame of `w x h` with a little variation, so no cache mistake can serve a stale one.
fn frame(w: u32, h: u32, seed: u8) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (i as u32) % w;
        p.copy_from_slice(&[(x ^ u32::from(seed)) as u8, 40, 200, 255]);
    }
    VideoFrame::new(w, h, px)
}

fn vram_mb() -> f64 {
    ferrous_render::process_usage().map_or(0.0, |u| u.vram_mb())
}

/// The compositor's own VRAM gauge (all five terms), in MB.
fn gauge_mb(r: &mut Renderer) -> f64 {
    r.take_pipeline_counters().vram_bytes as f64 / (1024.0 * 1024.0)
}

/// One measurement: the gauge and the process's VRAM before/after `cycles` runs of one class.
struct Sloped {
    name: &'static str,
    gauge: (f64, f64),
    proc: (f64, f64),
    cycles: u32,
}

impl Sloped {
    fn gauge_kib_per_cycle(&self) -> f64 {
        (self.gauge.1 - self.gauge.0) * 1024.0 / f64::from(self.cycles.max(1))
    }

    fn proc_kib_per_cycle(&self) -> f64 {
        (self.proc.1 - self.proc.0) * 1024.0 / f64::from(self.cycles.max(1))
    }
}

fn cycle(
    name: &'static str,
    cycles: u32,
    mut r: Renderer,
    warm: u32,
    mut step: impl FnMut(&mut Renderer, u32),
) -> (Renderer, Sloped) {
    for i in 0..warm {
        step(&mut r, i);
    }
    let _ = r.compose(&[]);
    let gauge0 = gauge_mb(&mut r);
    let proc0 = vram_mb();
    for i in 0..cycles {
        step(&mut r, warm + i);
    }
    let _ = r.compose(&[]);
    let gauge1 = gauge_mb(&mut r);
    let proc1 = vram_mb();
    (
        r,
        Sloped {
            name,
            gauge: (gauge0, gauge1),
            proc: (proc0, proc1),
            cycles,
        },
    )
}

fn main() {
    let cycles: u32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let (mut r, err) = Renderer::new(1920, 1080, true);
    if !r.is_gpu() {
        eprintln!("no GPU compositor ({err:?}); this harness needs one");
        std::process::exit(2);
    }
    println!(
        "vram_cycles: {} cycles per class, GPU compositor ({}), gauge {:.1} MB, process {:.1} MiB",
        cycles,
        r.describe(),
        gauge_mb(&mut r),
        vram_mb()
    );

    let small = frame(1920, 1080, 1);
    let big = frame(3840, 2160, 2);
    // A steady frame first: the canvas, the read-back slots and the pipelines exist.
    for _ in 0..3 {
        let _ = r.compose(&[Layer {
            frame: &small,
            transform: Transform::default(),
            filters: &[],
        }]);
    }

    let mut rows: Vec<Sloped> = Vec::new();

    // 0. Probe: the gauge must move when the picture set genuinely grows (8 x 4K source textures),
    //    or nothing below means anything.
    let four_k: Vec<VideoFrame> = (0..8).map(|i| frame(3840, 2160, i)).collect();
    {
        let _ = r.compose(&[]);
        let g0 = gauge_mb(&mut r);
        let layers: Vec<Layer<'_>> = four_k
            .iter()
            .map(|f| Layer {
                frame: f,
                transform: Transform::default(),
                filters: &[],
            })
            .collect();
        let _ = r.compose(&layers);
        let g1 = gauge_mb(&mut r);
        println!(
            "probe: 8 x 4K sources took the gauge from {g0:.1} to {g1:.1} MB ({:+.1} MB; 8 x 31.6 = \
             ~253 MB expected, the cache holds what the frame drew)",
            g1 - g0
        );
        // Drop them again and see whether the *process* gives the heap back (the gauge never counted
        // them: its cache term is the prefix/filter pool, not the source cache - see the audit).
        let proc_peak = vram_mb();
        drop(layers);
        // A drawing composition evicts the frames no longer in the scene; the evicted textures go to
        // the spare pool (capped at 8, by count, not by size).
        for _ in 1..=3 {
            let _ = r.compose(&[Layer {
                frame: &small,
                transform: Transform::default(),
                filters: &[],
            }]);
        }
        let c = r.take_pipeline_counters();
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        println!(
            "probe: after the 4K frames are gone, process VRAM is {:.1} MiB (peak {proc_peak:.1}); \
             gauge {:.1} MB = encoder {:.1} + nv12 {:.1} + spare {:.1} + canvas {:.1} + cache {:.1} + sources {:.1}",
            vram_mb(),
            mb(c.vram_bytes),
            mb(c.vram_encoder_bytes),
            mb(c.vram_nv12_bytes),
            mb(c.vram_spare_bytes),
            mb(c.vram_canvas_bytes),
            mb(c.vram_cache_bytes),
            mb(c.vram_sources_bytes)
        );
    }
    drop(four_k);

    // 1. Canvas resize churn: the old canvas + slots must be replaced, not retained.
    let s = cycle("canvas resize 1080p<->4K", cycles, r, 2, |r, i| {
        let (w, h) = if i % 2 == 0 {
            (3840, 2160)
        } else {
            (1920, 1080)
        };
        if let Err(e) = r.set_base_size(w, h) {
            eprintln!("resize refused: {e:#}");
        }
        let f = if i % 2 == 0 { &big } else { &small };
        let _ = r.compose(&[Layer {
            frame: f,
            transform: Transform::default(),
            filters: &[],
        }]);
    });
    r = s.0;
    rows.push(s.1);
    let _ = r.set_base_size(1920, 1080);

    // 2. Canvas release/realloc: a mode switch (main <-> vertical-only) must give the memory back
    //    and take the same amount again, not a bit more each time.
    let s = cycle("canvas release/realloc", cycles, r, 2, |r, i| {
        if i % 2 == 0 {
            r.set_canvas_usage(false, true);
        } else {
            r.set_canvas_usage(true, false);
        }
        let _ = r.compose(&[Layer {
            frame: &small,
            transform: Transform::default(),
            filters: &[],
        }]);
    });
    r = s.0;
    rows.push(s.1);
    r.set_canvas_usage(true, false);

    // 3. Preview width churn: a dock resizing the pane every cycle (the preview pass and its
    //    read-back buffer are per size).
    let s = cycle("preview width churn", cycles, r, 2, |r, i| {
        r.set_preview_width(Some(if i % 2 == 0 { 320 } else { 640 }));
        let _ = r.compose(&[Layer {
            frame: &small,
            transform: Transform::default(),
            filters: &[],
        }]);
    });
    r = s.0;
    rows.push(s.1);

    // 4. NV12 target churn: the encoder/Link output size alternating (a scaled link switching size).
    let s = cycle("nv12 size churn", cycles, r, 2, |r, i| {
        r.set_nv12(true);
        r.set_nv12_size(Some(if i % 2 == 0 {
            (1280, 720)
        } else {
            (1920, 1080)
        }));
        let _ = r.compose(&[Layer {
            frame: &small,
            transform: Transform::default(),
            filters: &[],
        }]);
    });
    r = s.0;
    rows.push(s.1);
    r.set_nv12_size(None);

    // 5. Layer-set churn: the source-texture cache and the spare pool, one source alternating with
    //    eight.
    let eight: Vec<VideoFrame> = (0..8).map(|i| frame(1920, 1080, i)).collect();
    let s = cycle("layer set churn", cycles, r, 2, |r, i| {
        if i % 2 == 0 {
            let _ = r.compose(&[Layer {
                frame: &small,
                transform: Transform::default(),
                filters: &[],
            }]);
        } else {
            let layers: Vec<Layer<'_>> = eight
                .iter()
                .map(|f| Layer {
                    frame: f,
                    transform: Transform::default(),
                    filters: &[],
                })
                .collect();
            let _ = r.compose(&layers);
        }
    });
    r = s.0;
    rows.push(s.1);

    // 6. Preview target publish/release: a pane that opens and closes its ring every cycle.
    let s = cycle("preview target publish/release", cycles, r, 2, |r, _| {
        let layers = [Layer {
            frame: &small,
            transform: Transform::default(),
            filters: &[],
        }];
        let _ = r.compose_to_target(CanvasTarget::Preview, &layers);
        let _ = r.compose(&[]);
    });
    r = s.0;
    rows.push(s.1);

    // 7. Encoder group start/stop (opt-in: needs NVENC). Every start opens a session and allocates
    //    its input ring; the class that matters most for VRAM.
    if std::env::var_os("AUDIT_ENCODERS").is_some() {
        let config = ferrous_nvenc::Config {
            codec: ferrous_nvenc::Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: ferrous_nvenc::Rate::Cbr(6000),
            preset: 6,
            keyframe_interval_frames: 60,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        };
        let s = cycle("encoder group start/stop", cycles, r, 1, |r, i| {
            match r.add_gpu_encoder(
                config.clone(),
                ferrous_render::EncoderGroupOptions::new(true),
            ) {
                Ok(attachment) => {
                    let _ = r.compose(&[Layer {
                        frame: &small,
                        transform: Transform::default(),
                        filters: &[],
                    }]);
                    drop(attachment);
                }
                Err(e) => {
                    if i == 0 {
                        eprintln!("encoder start failed: {e:#}");
                    }
                }
            }
            let _ = r.compose(&[]);
        });
        let _ = s.0;
        rows.push(s.1);
    }

    println!(
        "\n{:<32} {:>17} {:>17} {:>11} {:>11}",
        "class", "gauge before..after", "process before..after", "KiB/cycle", "proc KiB/cyc"
    );
    for row in &rows {
        println!(
            "{:<32} {:>7.1} .. {:>7.1} {:>7.1} .. {:>7.1} {:>11.1} {:>11.1}",
            row.name,
            row.gauge.0,
            row.gauge.1,
            row.proc.0,
            row.proc.1,
            row.gauge_kib_per_cycle(),
            row.proc_kib_per_cycle()
        );
    }
    println!(
        "\n(gauge = the compositor's own vram_bytes (encoder slots + NVENC NV12 pool + spare pools + \
         canvas targets + prefix/filter caches); process = DXGI local-segment usage, which counts \
         committed heaps and so does not fall when a texture goes back to the allocator. A positive \
         KiB/cycle on the gauge is a leak of that size per cycle. {} classes, {} cycles each.)",
        rows.len(),
        cycles
    );
}
