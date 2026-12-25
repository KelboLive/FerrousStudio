//! Does the GPU work stay flat, and does everything a change allocates come back?
//!
//! ```text
//! cargo run --release -p ferrous-render --example gpu_stress -- [steady frames] [churn cycles]
//! ```
//!
//! 1. **Steady**: a stream-shaped load (a new game picture every frame, a filtered 30 fps webcam, a
//!    still overlay, a landscape and a vertical canvas on one device, a 30 fps window preview). Every
//!    frame's work is counted; the same two frames should repeat for ever.
//! 2. **Churn**: random sources come and go, change size, filters, crop and place, the canvas and the
//!    preview change size, the vertical canvas is closed and reopened. After every cycle the first
//!    scene is composed again and the device's live allocations are read: they must not climb.
//!
//! It exits with 1 when either fails, so it can gate a build.

use std::collections::BTreeMap;
use std::time::Instant;

use ferrous_core::{Transform, VideoFrame};
use ferrous_render::{filters::GpuFilter, Layer, PipelineCounters, Renderer};

/// xorshift: the run must repeat.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit(&mut self) -> f32 {
        self.below(10_000) as f32 / 10_000.0
    }
}

fn picture(w: u32, h: u32, v: u8, alpha: u8) -> VideoFrame {
    let mut d = vec![v; (w * h * 4) as usize];
    for p in d.as_chunks_mut::<4>().0 {
        p[3] = alpha;
    }
    VideoFrame::new(w, h, d)
}

fn at(x: f32, y: f32, s: f32) -> Transform {
    Transform {
        x,
        y,
        scale_x: s,
        scale_y: s,
        ..Default::default()
    }
}

fn key() -> [GpuFilter; 2] {
    [
        GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        },
        GpuFilter::ColorCorrection {
            gamma: 0.1,
            contrast: 0.1,
            brightness: 0.0,
            saturation: 1.2,
            hue_shift: 0.0,
            opacity: 1.0,
        },
    ]
}

struct Load {
    games: Vec<VideoFrame>,
    cams: Vec<VideoFrame>,
    overlay: VideoFrame,
    filters: [GpuFilter; 2],
}

impl Load {
    fn new() -> Self {
        Self {
            games: (0..4)
                .map(|i| picture(1920, 1080, 20 + i * 9, 255))
                .collect(),
            cams: (0..3)
                .map(|i| picture(1280, 720, 90 + i * 9, 255))
                .collect(),
            overlay: picture(600, 200, 200, 120),
            filters: key(),
        }
    }

    fn frame(&self, main: &mut Renderer, vert: Option<&mut Renderer>, i: usize) {
        let (game, cam) = (&self.games[i % 4], &self.cams[(i / 2) % 3]);
        let layer = |frame, transform| Layer {
            frame,
            transform,
            filters: &[],
        };
        // The window preview runs at half the canvas rate.
        main.set_preview_width(i.is_multiple_of(2).then_some(960));
        main.compose(&[
            layer(game, at(0.0, 0.0, 1.0)),
            Layer {
                filters: &self.filters,
                ..layer(cam, at(1300.0, 700.0, 0.4))
            },
            layer(&self.overlay, at(40.0, 40.0, 1.0)),
        ]);
        if let Some(vert) = vert {
            vert.compose(&[
                layer(game, at(-600.0, 600.0, 1.2)),
                Layer {
                    filters: &self.filters,
                    ..layer(cam, at(0.0, 0.0, 0.8))
                },
            ]);
        }
    }
}

/// The per-frame work that a GPU usage graph follows, and the objects a steady frame must not make.
fn work(c: &PipelineCounters) -> [(&'static str, u64); 12] {
    [
        ("compose passes", c.compose_passes),
        ("layer draws", c.layer_draws),
        ("filter passes", c.filter_passes),
        ("nv12 passes", c.nv12_passes + c.source_nv12_passes),
        ("canvas copies", c.canvas_copies),
        ("read-backs", c.readbacks),
        ("new layer groups", c.layer_bind_groups_created),
        ("new filter groups", c.filter_bind_groups_created),
        ("new filter buffers", c.filter_buffers_created),
        ("new preview targets", c.preview_targets_created),
        ("buffer growths", c.scratch_growths),
        ("prefix builds", c.prefix_builds),
    ]
}

fn mib(b: u64) -> f64 {
    b as f64 / (1024.0 * 1024.0)
}

fn prepare(r: &mut Renderer) {
    r.set_bgra(false);
    r.set_pipelined(true);
}

fn steady(load: &Load, main: &mut Renderer, vert: &mut Renderer, frames: usize) -> bool {
    for i in 0..60 {
        load.frame(main, Some(vert), i);
    }
    main.take_pipeline_counters();
    vert.take_pipeline_counters();
    let before = main.device_memory();
    let mut seen: [BTreeMap<u64, usize>; 12] = Default::default();
    let mut ms = Vec::with_capacity(frames);
    let mut odd = Vec::new();
    let mut last: [Option<[u64; 12]>; 2] = [None, None];
    for i in 0..frames {
        let t = Instant::now();
        load.frame(main, Some(vert), i);
        ms.push(t.elapsed().as_secs_f32() * 1000.0);
        let (a, b) = (
            work(&main.take_pipeline_counters()),
            work(&vert.take_pipeline_counters()),
        );
        let sum: [u64; 12] = std::array::from_fn(|k| a[k].1 + b[k].1);
        for (k, v) in sum.iter().enumerate() {
            *seen[k].entry(*v).or_default() += 1;
        }
        // Even and odd frames differ (preview, webcam); frames of one kind must not.
        if last[i % 2].is_some_and(|l| l != sum) {
            odd.push(i);
        }
        last[i % 2] = Some(sum);
    }
    let after = main.device_memory();
    ms.sort_by(f32::total_cmp);
    let pick = |q: f32| ms[((ms.len() - 1) as f32 * q) as usize];
    println!("STEADY  {frames} frames, both canvases");
    println!(
        "  time per frame: median {:.1} ms, 95 % {:.1}, 99 % {:.1}, worst {:.1}",
        pick(0.5),
        pick(0.95),
        pick(0.99),
        pick(1.0)
    );
    for (k, (name, _)) in work(&PipelineCounters::default()).iter().enumerate() {
        let list: Vec<String> = seen[k].iter().map(|(v, n)| format!("{v} x{n}")).collect();
        println!("  {name:20} {}", list.join(", "));
    }
    println!(
        "  frames whose work changed: {} {:?}",
        odd.len(),
        &odd[..odd.len().min(8)]
    );
    if let (Some(a), Some(b)) = (before, after) {
        println!(
            "  GPU memory: {} objects, {:.1} MiB -> {} objects, {:.1} MiB",
            a.0,
            mib(a.1),
            b.0,
            mib(b.1)
        );
        return odd.is_empty() && b.0 <= a.0;
    }
    odd.is_empty()
}

fn churn(load: &Load, main: &mut Renderer, cycles: usize) -> bool {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut marks: Vec<(usize, usize, u64)> = Vec::new();
    let settle = |main: &mut Renderer, vert: &mut Renderer| {
        for i in 0..40 {
            load.frame(main, Some(vert), i);
        }
    };
    let mut vert = main.new_sharing(1080, 1920).expect("same device");
    prepare(&mut vert);
    settle(main, &mut vert);
    for cycle in 0..cycles {
        // Sizes and chains a person's evening of fiddling would go through.
        let pics: Vec<VideoFrame> = (0..1 + rng.below(7))
            .map(|_| {
                let (w, h) = (16 + rng.below(1900) as u32, 16 + rng.below(1060) as u32);
                picture(w, h, rng.next() as u8, [255, 90][rng.below(2) as usize])
            })
            .collect();
        let chain = key();
        for _ in 0..6 {
            let layers: Vec<Layer<'_>> = pics
                .iter()
                .map(|f| Layer {
                    frame: f,
                    transform: Transform {
                        rotation: [0.0, 0.0, 33.0][rng.below(3) as usize],
                        flip_x: rng.below(2) == 0,
                        crop: [rng.below(8) as u32, 0, rng.below(8) as u32, 0],
                        ..at(
                            rng.unit() * 1600.0 - 200.0,
                            rng.unit() * 900.0 - 100.0,
                            0.1 + rng.unit() * 1.5,
                        )
                    },
                    filters: &chain[..rng.below(3) as usize],
                })
                .collect();
            main.set_preview_width(Some(320 + 64 * rng.below(20) as u32));
            main.compose(&layers);
            vert.compose(&layers);
        }
        match rng.below(4) {
            0 => {
                // Another output resolution, and back.
                main.set_canvas_size(1280, 720).expect("resize");
                load.frame(main, Some(&mut vert), 0);
                main.set_canvas_size(1920, 1080).expect("resize");
            }
            1 => {
                // Vertical switched off and on again.
                drop(vert);
                vert = main.new_sharing(1080, 1920).expect("same device");
                prepare(&mut vert);
            }
            _ => {}
        }
        settle(main, &mut vert);
        if let Some((n, bytes)) = main.device_memory() {
            marks.push((cycle, n, bytes));
        }
    }
    println!("CHURN   {cycles} rounds of random changes, back to the first scene after each");
    if marks.is_empty() {
        println!("  this backend cannot report its memory");
        return true;
    }
    let step = (marks.len() / 8).max(1);
    for m in marks.iter().step_by(step).chain(marks.last()) {
        println!(
            "  round {:4}: {:4} objects, {:7.1} MiB",
            m.0 + 1,
            m.1,
            mib(m.2)
        );
    }
    for (label, n, bytes) in main.device_memory_by_label().into_iter().take(10) {
        println!("    {n:4} x {label:28} {:7.1} MiB", mib(bytes));
    }
    // The caches may fill during the first quarter; after that the peak must not rise.
    let q = marks.len() / 4;
    let top = |m: &[(usize, usize, u64)]| {
        (
            m.iter().map(|x| x.1).max().unwrap_or(0),
            m.iter().map(|x| x.2).max().unwrap_or(0),
        )
    };
    let (early, late) = (top(&marks[q..q * 2]), top(&marks[marks.len() - q..]));
    println!(
        "  peak, second quarter: {} objects, {:.1} MiB; last quarter: {} objects, {:.1} MiB",
        early.0,
        mib(early.1),
        late.0,
        mib(late.1)
    );
    late.0 <= early.0 + 4 && late.1 <= early.1 + early.1 / 20
}

fn main() {
    let mut args = std::env::args().skip(1).filter_map(|a| a.parse().ok());
    let (frames, cycles) = (args.next().unwrap_or(1200), args.next().unwrap_or(120));
    let (mut main, why) = Renderer::new(1920, 1080, true);
    if let Some(why) = why {
        println!("no GPU: {why}");
        return;
    }
    println!("{}", main.describe());
    let load = Load::new();
    prepare(&mut main);
    let flat = {
        let mut vert = main.new_sharing(1080, 1920).expect("same device");
        prepare(&mut vert);
        steady(&load, &mut main, &mut vert, frames)
    };
    let bounded = churn(&load, &mut main, cycles);
    println!(
        "RESULT  work per frame {}, memory {}",
        if flat { "flat" } else { "NOT FLAT" },
        if bounded { "bounded" } else { "GROWS" }
    );
    if !(flat && bounded) {
        std::process::exit(1);
    }
}
