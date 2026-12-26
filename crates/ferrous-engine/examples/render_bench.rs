//! Render-loop frame pacing and per-stage cost under a realistic load.
//! `cargo run --release -p ferrous-engine --example render_bench -- [secs] [cpu|gpu] [scene] [--warmup <sec>] [--json <path>]`
//!
//! Arguments:
//!
//! - `secs`: measured seconds (default 10).
//! - `cpu|gpu`: renderer (default `cpu`).
//! - `scene`: the scene name (default `light`; see the list below).
//! - `--warmup <sec>`: seconds slept before the counters are read (default 3, the fixed warm-up this
//!   bench used to hard-code), so a caller can control what `tools/bench-all.ps1 -WarmupSec` means.
//! - `--json <path>`: also write the same rows as machine-readable JSON (schema
//!   `ferrous.render-bench`, version 1). The human lines below are unchanged: `tools/` parses them.
//! - `FERROUS_BENCH_BASE=2560x1440`: builds the layout rows on this canvas instead of the row's own
//!   size (1080p, or 4K for the `4k`/`encode4k*` rows), so one row can be priced at two resolutions.
//!
//! light: 1080p60 canvas, a moving full-screen source (stand-in for game
//!        capture), a scaled overlay, text, preview on.
//! heavy: light + 1080x1920 vertical canvas + an Ferrous Link JPEG output
//!        with a receiver attached (shares the CPU, like a real setup).
//! 4k:    3840x2160 canvas -> 1080p output (the P0-6 shape); the pipeline line reports the
//!        per-frame compose pass GPU time and canvas copies so that change can be measured.
//! static: the shape B4/B3 exist for: a still full-canvas colour, a still colour strip and a
//!        still text overlay, plus one small 320x180 TestPattern box that moves. The
//!        animated full-screen source in `light` is a different picture every frame, so it can
//!        never hit the static prefix or damage only part of the canvas; this scene does both
//!        (~3 % of the canvas tiles per frame after warm-up).
//! filters: the same static layout, with three built-in GPU filters (colour correction,
//!        chroma key, LUT) on the moving box, so `filter passes` is a steady 3 per frame.
//!        A filtered dynamic layer is deliberately not damage-tile safe, so this scene
//!        full-composes each frame (the filters are the point here, not the tiles).
//! occl: the occlusion cull's row. `FERROUS_BENCH_OCCLUDED_LAYERS` (default 1) full-canvas
//!        TestPattern layers, each with a real filter chain (so each is a chain pass every frame),
//!        all of them under one provably opaque full-canvas cover, plus one small moving TestPattern
//!        box above the cover so the frame is composed every tick (a still picture would be served
//!        from the memo, which is a different win). `FERROUS_BENCH_OCCLUDER=color|pattern|none`
//!        picks the cover: `color` is one still opaque frame (the alpha proof is scanned once and
//!        memoised), `pattern` is a live one (new buffer every frame, so the proof scans every
//!        frame - the cost side of the cull), `none` is the no-cover control. Runs A/B with
//!        `FERROUS_NO_LAYER_CULL=1` on the same binary.
//! filters-ab: FILTERS-AB's row. The `light` program layout, plus one filtered item in a second//!        scene that only the preview target composes: the item alone, through the pane's staged
//!        chain (`B`) or with no chain at all (`A`), at 30 fps into the preview ring with one
//!        consumer held. `FERROUS_BENCH_AB=off|original|filtered` picks the state (default
//!        `filtered`); `FERROUS_BENCH_AB_HOLD=0` enables the ring and the request but holds no
//!        consumer (the "enabled, not displayed" shape). The row prints the compose/filter passes,
//!        read-backs (bgra), ring MiB and the side compose's own GPU time, so the A/B cost is
//!        measured against `filters` and `studio` instead of assumed.
//! encode: the static layout + an in-process NVENC recording (`zero_copy_encoding`), i.e. the
//!        real encoder fabric: one canvas -> slot copy per frame, one VideoProcessorBlt per
//!        submitted picture, one session. If NVENC cannot start it says so and the scene keeps
//!        running as the static layout.
//! encode4k: the shape P0-6/E2 is about: a **4K canvas** with a **1080p60 in-process NVENC stream**
//!        (live profile: no look-ahead, no multipass, a 4-picture NV12 pool), 6 Mbit/s CBR. The
//!        stream goes to a local UDP socket the row drains itself, because a live target has no
//!        handshake: nothing else is needed for the output to keep running for the whole run. The
//!        muxer's transport is not part of the measured shape — the counters are the same ones
//!        `encode` prints (compose width/height, compose passes, canvas/slot copies, vp blits,
//!        sessions, VRAM, work mean), which is what makes "compose at 4K vs at 1080p" a measurement
//!        instead of an argument. Compare with `4k` (FFmpeg path, composes at 1080p).
//! encode4kheavy: `encode4k` with a **full-canvas moving TestPattern** instead of the static layout
//!        (and no prefix-cache hit), so the 4× full-canvas compose is paid every frame together
//!        with the 4K slot copy and encoder VRAM. `encodeheavy` is the same scene at a 1080p canvas:
//!        the "compose at the encoder's size" counterfactual for the same full fill.
//! studio: the light layout as the program and a second scene as studio mode's preview, with the
//!        preview target's ring enabled at 30 fps and one consumer held for the whole run (a pane
//!        that nobody holds is not composed, so the hold is what makes the cost reproducible).
//!        `pipe/frame` then shows the program's passes plus one preview compose every second
//!        frame; compare against `light` for the added cost and against `light` with the render
//!        half reverted for the "studio off" numbers.
//! ring: the **program** ring (the target the shell's Preview dock consumes), at
//!        `FERROUS_BENCH_RING_FPS` (default 30) on the 60 fps loop, one consumer held, the CPU
//!        preview off — so the ring is the program picture's only consumer. This is the row for
//!        R1/R2 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the rate gate must gate the
//!        *compositions* (`compose passes` halves with the rate), and a publication must not pay a
//!        full-canvas 3D blit (`canvas copies` stays at the publication rate, the copy is on the
//!        copy engine). Run it at 60 and at 30 and compare the pipe line; the program layout is
//!        `light`'s (a moving full-canvas source), so every skipped frame is a whole compose.
//! projector1/2/3: N projectors, each showing a scene distinct from the program, at 30 fps.
//!        A scene projector is one scene compose at canvas size into its own ring, only while a
//!        consumer holds it — exactly the shape of studio mode's preview target, which is what
//!        this row uses **until the `scene:{name}` target lands**. Only the first projector can be
//!        modelled today (there is one extra distinct-scene target: `preview`); the row prints
//!        `modeled=m unavailable=n` so a partial run is never read as the cost of N. Replace the
//!        `Preview` target in the projector setup block when the projector FFI lands; the rows keep
//!        their meaning (N distinct scene composes at the same rate).
//! multiview: the live grid (tier (b) of `docs/archive/wip/perf/MULTIVIEW-DESIGN.md`). Nine distinct scenes
//! as nine tiles, each composed **alone** at tile size (480 wide on a 1080p canvas) into one sheet
//! ring at 30 fps, one consumer held for the whole run. The row prints `compose passes/frame`,
//! the sheet's own compose GPU (and per tile), `read-backs/frame`, the preview's GPU time and the
//! programme compose width, so the grid's cost is measured against `light` instead of assumed.
//! `FERROUS_BENCH_MV=off` runs the same layout with the dock closed (no request, no ring, no
//! composes): every number in the row must then return to `light`'s.
//! preview: the `light` layout with the **preview as the only consumer** (no output, no ring), at
//!        `FERROUS_BENCH_PREVIEW_WIDTH` (default 480) and `FERROUS_BENCH_PREVIEW_FPS` (default 0 =
//!        every frame). `preview-base` additionally requests the program ring, so the canvas stays
//!        at the base size and the preview pass is a real downsample (the shape a ring/output
//!        consumer forces). These are the rows for `docs/archive/PREVIEW-GPU-COST.md`: they print the
//!        compose size, passes, copies/read-backs and work, and the engine log's `GPU per pass`
//!        line (with `FERROUS_PERF_LOG=1`) gives the main pass, the preview pass and `compose
//!        total` separately.
//! projector-idle: the projector set is configured but **no consumer holds it**, and no ring is
//!        requested (a shell with no projector window open must not request one: `any_shared_wanted`
//!        forces the program compose to the base size). This is the row that must stay flat, so it
//!        is counter-identical to `light`: work mean, compose passes, copies and read-backs must not
//!        move. Measure it against `light` from the same invocation (see
//!        `tools/pipeline-budget.ps1 -Projectors`). `FERROUS_BENCH_PROJECTOR_PREWARM=1` measures the
//!        eager enabled-but-unheld ring separately (`prewarm=true`); that variant is reported, not
//!        gated, because the forced base compose is real and is not a projector compose.
#![allow(clippy::field_reassign_with_default)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferrous_core::{
    filters::{Filter, VideoFilter},
    LinkCodec, LinkOutputSettings, LinkSourceTarget, RateControl, RendererMode, SceneCollection,
    Settings, SourceConfig, TextAlign, Transform, Transition, TransitionKind, VideoSettings,
};
use ferrous_engine::{
    CanvasTarget, Engine, FilterPreview, FilterPreviewSide, PreviewConfig, SharedPreviewConfig,
    SharedPreviewFormat, FRAME_STAGES,
};
use serde_json::{json, Map, Value};

fn pct(v: &mut [f32], p: f32) -> f32 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f32 * p) as usize]
}

/// Rounds to 3 decimals for the JSON document; the human lines keep their own formatting.
fn round3(v: f32) -> f64 {
    (f64::from(v) * 1000.0).round() / 1000.0
}

/// Rounds a byte-derived MB value to 2 decimals (the document's VRAM fields).
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// A per-frame rate from a cumulative counter, rounded to 3 decimals; 0 frames is 0.
fn fmt_per(total: u64, frames: u64) -> f64 {
    if frames == 0 {
        return 0.0;
    }
    ((total as f64 / frames as f64) * 1000.0).round() / 1000.0
}

/// A local UDP endpoint for the `encode4k` row's stream, drained for the whole run.
///
/// The row needs a *live* target (the live encoder profile: no look-ahead, a 4-picture NV12 pool),
/// but a real RTMP receiver needs a handshake and a network. UDP has neither: FFmpeg's mpegts output
/// just sends datagrams, and reading them on this end means a full receive buffer can never
/// back-pressure the muxer. Nothing about the transport reaches the counters the row measures
/// (compose size, copies, vp blits, sessions, VRAM), which all come from the render thread.
struct StreamSink {
    port: u16,
    _socket: std::net::UdpSocket,
}

impl StreamSink {
    fn bind() -> Self {
        let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).expect("a local UDP socket");
        let port = socket.local_addr().expect("the bound address").port();
        let reader = socket.try_clone().expect("a cloned socket handle");
        std::thread::Builder::new()
            .name("bench-udp-drain".into())
            .spawn(move || {
                let mut buf = vec![0u8; 65_536];
                // Blocks until a datagram arrives; the thread ends with the process (or if the
                // socket goes away), which is exactly what a receiver that never stalls looks like.
                while reader.recv(&mut buf).is_ok() {}
            })
            .expect("the drain thread");
        Self {
            port,
            _socket: socket,
        }
    }
}

/// What the command line asked for. Positionals keep their documented order and meaning; the two
/// flags may appear anywhere and are removed before the positionals are read.
struct BenchArgs {
    secs: u64,
    gpu: bool,
    scene: String,
    warmup_secs: u64,
    json: Option<PathBuf>,
}

fn print_usage() {
    println!(
        "usage: render_bench [secs] [cpu|gpu] [scene] [--warmup <sec>] [--json <path>]\n\
         \n\
         scenes: light static filters heavy 4k encode encode4k encode4kfile encode4kheavy encodeheavy encode-mixed studio preview preview-base projector1 projector2 projector3\n\
         \x20       projector-idle multiview filters-ab ring luma prefix occl (default light)\n\
         --warmup <sec>  seconds slept before the counters are read (default 3)\n\
         --json <path>   also write the rows as JSON (ferrous.render-bench v1)"
    );
}

fn parse_args(raw: impl IntoIterator<Item = String>) -> BenchArgs {
    let mut positional: Vec<String> = Vec::new();
    let mut warmup_secs = 3u64;
    let mut json = None;
    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        if let Some(rest) = arg.strip_prefix("--warmup=") {
            match rest.trim_end_matches('s').parse::<u64>() {
                Ok(secs) => warmup_secs = secs,
                Err(_) => {
                    eprintln!(
                        "render_bench: --warmup needs a whole number of seconds, got '{rest}'"
                    );
                    std::process::exit(2);
                }
            }
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--json=") {
            if rest.is_empty() {
                eprintln!("render_bench: --json needs a path");
                std::process::exit(2);
            }
            json = Some(PathBuf::from(rest));
            continue;
        }
        match arg.as_str() {
            "--warmup" => match it.next() {
                Some(value) => match value.trim_end_matches('s').parse::<u64>() {
                    Ok(secs) => warmup_secs = secs,
                    Err(_) => {
                        eprintln!(
                            "render_bench: --warmup needs a whole number of seconds, got '{value}'"
                        );
                        std::process::exit(2);
                    }
                },
                None => {
                    eprintln!("render_bench: --warmup needs a number of seconds");
                    std::process::exit(2);
                }
            },
            "--json" => match it.next() {
                Some(value) if !value.is_empty() => json = Some(PathBuf::from(value)),
                _ => {
                    eprintln!("render_bench: --json needs a path");
                    std::process::exit(2);
                }
            },
            "--help" | "-h" => {
                print_usage();
                std::process::exit(0);
            }
            _ => positional.push(arg.clone()),
        }
    }
    let secs = positional
        .first()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let gpu = positional.get(1).is_some_and(|s| s == "gpu");
    let scene = positional
        .get(2)
        .map(String::as_str)
        .unwrap_or("light")
        .to_string();
    BenchArgs {
        secs,
        gpu,
        scene,
        warmup_secs,
        json,
    }
}

/// Top-left of the animated box over a `canvas` at time `t` seconds. Slow enough that the
/// frame-to-frame damage stays a thin union around one 320x180 box.
fn box_position(t: f32, canvas: (u32, u32)) -> (f32, f32) {
    let (w, h) = (320.0f32, 180.0f32);
    let x = (canvas.0 as f32 - w) * (0.5 + 0.5 * (t * 0.25).sin());
    let y = (canvas.1 as f32 - h) * (0.5 + 0.5 * (t * 0.18 + 1.7).cos());
    (x, y)
}

/// Moves an item to `(x, y)` (top-left, canvas pixels).
fn place(scenes: &mut SceneCollection, id: u64, x: f32, y: f32) {
    if let Some(i) = scenes
        .current_scene_mut()
        .items
        .iter_mut()
        .find(|i| i.id == id)
    {
        i.transform.x = x;
        i.transform.y = y;
    }
}

/// A 3x3x3 identity `.cube` LUT, written next to the bench's scratch files. Identity so the
/// scene stays deterministic, but a real LUT pass runs (the filter only plans a pass when the
/// file parses).
fn write_identity_lut(path: &std::path::Path) -> std::io::Result<()> {
    let mut text = String::from("TITLE \"render_bench identity\"\nLUT_3D_SIZE 3\n");
    for b in 0..3 {
        for g in 0..3 {
            for r in 0..3 {
                let (r, g, b) = (r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0);
                text.push_str(&format!("{r:.1} {g:.1} {b:.1}\n"));
            }
        }
    }
    std::fs::write(path, text)
}

/// The `filters` row's chain, and the A/B item's: two stateless colour steps (fused to one pass) and
/// a real `.cube` LUT step. `brightness` lets the A/B stage a chain that differs from the item's
/// applied one, which is what the pane sends while the user edits.
fn filtered_chain(lut: &std::path::Path, brightness: f32) -> Vec<Filter<VideoFilter>> {
    let mut filters = vec![
        Filter {
            enabled: true,
            filter: VideoFilter::ColorCorrection {
                gamma: 0.10,
                contrast: 0.15,
                brightness,
                saturation: 0.25,
                hue_shift: 15.0,
                opacity: 1.0,
            },
        },
        Filter {
            enabled: true,
            filter: VideoFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            },
        },
    ];
    if lut.exists() {
        filters.push(Filter {
            enabled: true,
            filter: VideoFilter::Lut {
                path: lut.to_path_buf(),
                amount: 0.8,
            },
        });
    }
    filters
}

/// `n` steps, all pointwise, so the compositor fuses them into **one** pass however many there are
/// (`MAX_FUSED` = 8, `gpufx.rs:17`; `groups` splits only on a scroll, a conflicting LUT/mask, or 8).
/// `n <= 3` is `filtered_chain` shortened, so the default rows are unchanged. `identity` swaps the
/// whole chain for untouched defaults, which `GpuFilter::is_identity` drops before any pass is
/// recorded (`filters.rs:351`, `:724`) — the "drop identity filters" A/B.
fn filtered_chain_n(
    lut: &std::path::Path,
    brightness: f32,
    n: usize,
    identity: bool,
) -> Vec<Filter<VideoFilter>> {
    if identity {
        // Every one of these is the untouched default: a colour step at zero, a scroll of 0 px, a
        // LUT at amount 0. None can change a pixel.
        return vec![
            Filter {
                enabled: true,
                filter: VideoFilter::ColorCorrection {
                    gamma: 0.0,
                    contrast: 0.0,
                    brightness: 0.0,
                    saturation: 0.0,
                    hue_shift: 0.0,
                    opacity: 1.0,
                },
            },
            Filter {
                enabled: true,
                filter: VideoFilter::Scroll {
                    speed_x: 0.0,
                    speed_y: 0.0,
                },
            },
            Filter {
                enabled: true,
                filter: VideoFilter::Lut {
                    path: lut.to_path_buf(),
                    amount: 0.0,
                },
            },
        ];
    }
    let mut filters = filtered_chain(lut, brightness);
    // Past three, more pointwise colour steps: same picture cost per step, still one pass.
    let mut extra = 1.0f32;
    while filters.len() < n {
        filters.push(Filter {
            enabled: true,
            filter: VideoFilter::ColorCorrection {
                gamma: 0.01 * extra,
                contrast: 0.01,
                brightness,
                saturation: 0.05,
                hue_shift: 1.0,
                opacity: 1.0,
            },
        });
        extra += 1.0;
    }
    filters.truncate(n.max(1));
    filters
}

/// A projector row: how many projectors it describes, whether the set is configured but unheld,
/// and whether it is the multiview grid target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProjectorRow {
    requested: usize,
    idle: bool,
    multiview: bool,
}

fn projector_row(scene: &str) -> Option<ProjectorRow> {
    match scene {
        "projector1" => Some(ProjectorRow {
            requested: 1,
            idle: false,
            multiview: false,
        }),
        "projector2" => Some(ProjectorRow {
            requested: 2,
            idle: false,
            multiview: false,
        }),
        "projector3" => Some(ProjectorRow {
            requested: 3,
            idle: false,
            multiview: false,
        }),
        "projector-idle" => Some(ProjectorRow {
            // The configured set the idle row describes; no consumer holds it either way.
            requested: std::env::var("FERROUS_BENCH_PROJECTOR_COUNT")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v: &usize| *v > 0)
                .unwrap_or(1),
            idle: true,
            multiview: false,
        }),
        "multiview" => Some(ProjectorRow {
            requested: 1,
            idle: false,
            multiview: true,
        }),
        _ => None,
    }
}

/// Samples the preview target's own compose GPU time, once per published slot. The value is the
/// side render's timestamp (`EngineStatus::preview_gpu_ms`); it only exists while a stats consumer
/// is collecting, which this bench turns on at startup. Returns empty when no side compose ran.
fn sample_side_gpu(engine: &Engine, secs: u64) -> Vec<f32> {
    let mut samples = Vec::new();
    let start = Instant::now();
    let mut last_serial = u64::MAX;
    while start.elapsed() < Duration::from_secs(secs) {
        if let Some(published) = engine.shared_target(CanvasTarget::Preview) {
            if published.serial != last_serial {
                last_serial = published.serial;
                if let Some(ms) = engine.status().preview_gpu_ms {
                    samples.push(ms);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    samples
}

/// Sleeps `secs`, and for the transition row flips the program scene every 200 ms: a transition only
/// starts on a programme change, so this is what makes the measured window a stream of transitions.
/// Both are needed: the loop compares the live scene index and starts the transition from the
/// previous picture, so the flip is the only trigger there is.
fn wait_flipping(engine: &Engine, scenes: &mut SceneCollection, secs: u64) {
    const FLIP: Duration = Duration::from_millis(200);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut flip = false;
    loop {
        flip = !flip;
        scenes.current = usize::from(flip);
        engine.set_scenes(scenes);
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(FLIP.min(deadline - now));
    }
}

/// Sum of the shared ring allocations currently reported by the engine (BGRA8, 3 slots each).
/// This is an allocation size computed from the published metadata, not a measurement of process
/// VRAM; `tools/gpu-probe.ps1` is the source for the latter.
fn ring_vram_mb(previews: impl IntoIterator<Item = Option<ferrous_engine::SharedPreview>>) -> f64 {
    previews
        .into_iter()
        .flatten()
        .map(|p| 3.0 * f64::from(p.width) * f64::from(p.height) * 4.0 / (1024.0 * 1024.0))
        .sum()
}

/// Samples the multiview sheet's own compose GPU time, once per published slot. The value is the
/// sheet pass's timestamp (`MultiviewStatus::gpu_ms`); it only exists while a stats consumer is
/// collecting, which this bench turns on at startup.
fn sample_multiview_gpu(engine: &Engine, secs: u64) -> Vec<f32> {
    let mut samples = Vec::new();
    let start = Instant::now();
    let mut last_serial = u64::MAX;
    while start.elapsed() < Duration::from_secs(secs) {
        if let Some(status) = Some(engine.multiview_status()) {
            if status.drawn_tiles > 0 {
                if let Some(serial) = status.serial {
                    if serial != last_serial {
                        last_serial = serial;
                        if let Some(ms) = status.gpu_ms {
                            samples.push(ms);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    samples
}

/// Process CPU seconds (kernel + user, every thread) since the process started: the shape the
/// converter port used for its before/after. Process-wide, so it counts the sampler threads and
/// wgpu's own as well as the render thread; read it next to `work mean`, not instead of it.
#[cfg(windows)]
fn process_cpu_seconds() -> Option<f64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: a query on the current process with four out-parameters.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .ok()?;
    }
    let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64;
    Some((ticks(kernel) + ticks(user)) / 1e7)
}

#[cfg(not(windows))]
fn process_cpu_seconds() -> Option<f64> {
    None
}

/// A process-wide allocation counter for the audit's per-frame allocation question (R8:
// "allocations per composition"). Counting is off unless `FERROUS_BENCH_ALLOC=1`; the counter is one
// relaxed add per allocation, so even on it costs nothing measurable next to the allocator itself.
//
// Two further readings exist because a bare count cannot say *what* allocates:
//
// - `alloc_zeroed` is forwarded through here, so the bytes the caller asked to come back zeroed
//   (`vec![0u8; n]`, `vec![0.0; n]`, `resize(n, 0)`) are counted apart from plain allocations. That
//   is the memory the converter port removed (`ferrous-output` `0fc88d8`: 19-49 MB of first-touch
//   zeroing per frame -> 0).
// - `FERROUS_BENCH_ALLOC_TRACE=<n>` keeps the `std::backtrace::Backtrace` of every n-th allocation
//   in the measured window (`1` means every 32nd), so the count can be attributed to call sites and
//   threads instead of guessed at. Sampling is off by default, and the tracer's own memory is not
//   counted, so the count the trace runs with is the same one the plain runs report.
struct CountingAlloc;

static ALLOCS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Never reset: every allocation since the process started (startup + the measured window).
static ALLOCS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ALLOC_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ZERO_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static COUNTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TRACING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TRACE_EVERY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(32);
static TRACE_N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TRACE_DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TRACE_SAMPLES: std::sync::Mutex<Vec<TraceSample>> = std::sync::Mutex::new(Vec::new());
const TRACE_CAP: usize = 12_000;

use std::alloc::{GlobalAlloc, System};
use std::sync::atomic::Ordering;

struct TraceSample {
    thread: Option<String>,
    size: usize,
    zeroed: bool,
    bt: std::backtrace::Backtrace,
}

thread_local! {
    /// Set while this thread is inside the tracer, so the tracer's own allocations are neither
    /// counted nor sampled (and cannot recurse).
    static IN_TRACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One allocation, as the allocator sees it.
#[inline]
fn note_alloc(size: usize, zeroed: bool) {
    if !COUNTING.load(Ordering::Relaxed) {
        return;
    }
    if TRACING.load(Ordering::Relaxed) && IN_TRACE.try_with(|g| g.get()).unwrap_or(true) {
        return;
    }
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    ALLOCS_TOTAL.fetch_add(1, Ordering::Relaxed);
    ALLOC_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    if zeroed {
        ZERO_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    }
    if TRACING.load(Ordering::Relaxed) {
        trace_sample(size, zeroed);
    }
}

/// Keeps every `TRACE_EVERY`-th allocation's backtrace. Called from the allocator hook, so it must
/// not allocate anything the hook would count (see [`IN_TRACE`]) and must not block on another
/// thread's lock (`try_lock`: a lost sample is counted in `TRACE_DROPPED`).
fn trace_sample(size: usize, zeroed: bool) {
    let every = TRACE_EVERY.load(Ordering::Relaxed).max(1);
    if !TRACE_N
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(every)
    {
        return;
    }
    if IN_TRACE.try_with(|g| g.get()).unwrap_or(true) {
        return;
    }
    let _ = IN_TRACE.try_with(|g| g.set(true));
    let thread = std::thread::current().name().map(str::to_string);
    let bt = std::backtrace::Backtrace::force_capture();
    let mut kept = false;
    if let Ok(mut v) = TRACE_SAMPLES.try_lock() {
        if v.len() < TRACE_CAP {
            v.push(TraceSample {
                thread,
                size,
                zeroed,
                bt,
            });
            kept = true;
        }
    }
    if !kept {
        TRACE_DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    let _ = IN_TRACE.try_with(|g| g.set(false));
}

// SAFETY: every method forwards to `System` unchanged; the counters are relaxed adds, and the
// backtrace path (when enabled) is re-entrancy guarded by `IN_TRACE`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        note_alloc(layout.size(), false);
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        note_alloc(layout.size(), true);
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new: usize) -> *mut u8 {
        note_alloc(layout.size(), false);
        System.realloc(ptr, layout, new)
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Starts a fresh measured window: the counters report this window only (the audit's numbers
/// included process startup, which is amortised over the run length).
fn reset_allocs() {
    ALLOCS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    ZERO_BYTES.store(0, Ordering::Relaxed);
}

/// Allocations since the last call, and the per-frame rate over `frames`.
fn take_allocs(frames: u64) -> (u64, f64) {
    let n = ALLOCS.swap(0, Ordering::Relaxed);
    (n, n as f64 / frames.max(1) as f64)
}

/// Frames of a sampled backtrace that are the allocator's own plumbing, not the allocation site.
fn is_plumbing(name: &str) -> bool {
    name.starts_with("alloc::")
        || name.starts_with("<alloc::")
        || name.starts_with("std::alloc")
        || name.starts_with("core::alloc")
        || name.starts_with("core::ptr")
        || name.starts_with("std::sys::")
        || name.contains("backtrace")
        || name.contains("CountingAlloc")
}

/// The first three frames of a sample that are not plumbing, as `a <- b <- c` with the source
/// location of each. [`std::backtrace::Backtrace::frames`] is unstable, so the rendered form is
/// parsed instead (it carries the demangled name and, with debug info, `at <file>:<line>`; inline
/// frames are listed as their own entries).
fn sample_site(text: &str) -> String {
    let mut frames: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(loc) = t.strip_prefix("at ") {
            if let Some(last) = frames.last_mut() {
                if last.1.is_empty() && loc != "<unknown>" {
                    let short = loc.rsplit(['\\', '/']).next().unwrap_or(loc);
                    last.1 = short.to_string();
                }
            }
            continue;
        }
        if let Some((n, name)) = t.split_once(": ") {
            if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) {
                frames.push((name.to_string(), String::new()));
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    // A sample's stack starts inside the hook itself: `trace_sample <- note_alloc <- __rust_alloc
    // <- <the allocation site>`. Everything up to and including the allocator shim is skipped, so
    // the first frames shown are the caller's.
    let mut past_shim = false;
    for (name, loc) in frames {
        if !past_shim {
            if name.contains("__rust_alloc") || name.contains("CountingAlloc") {
                past_shim = true;
            }
            continue;
        }
        if is_plumbing(&name) {
            continue;
        }
        let mut s = if name.len() > 120 {
            format!("{}+", &name[..120])
        } else {
            name
        };
        if !loc.is_empty() {
            s.push_str(&format!(" ({loc})"));
        }
        parts.push(s);
        if parts.len() == 3 {
            break;
        }
    }
    if parts.is_empty() {
        "<no symbols>".into()
    } else {
        parts.join(" <- ")
    }
}

/// Prints the sampled attribution: per call site, per thread, and how much of the sampled traffic
/// was zeroed memory. Off unless `FERROUS_BENCH_ALLOC_TRACE` asked for it.
fn dump_trace(frames: u64) -> Value {
    let every = TRACE_EVERY.load(Ordering::Relaxed).max(1);
    let dropped = TRACE_DROPPED.swap(0, Ordering::Relaxed);
    let samples = match TRACE_SAMPLES.lock() {
        Ok(mut v) => std::mem::take(&mut *v),
        Err(_) => Vec::new(),
    };
    let total = samples.len() as u64;
    /// Sampled count, requested bytes, zeroed samples and zeroed bytes for one call site.
    #[derive(Default)]
    struct Acc {
        n: u64,
        bytes: u64,
        zeroed: u64,
        zeroed_bytes: u64,
    }
    let mut sites: std::collections::HashMap<(String, String), Acc> =
        std::collections::HashMap::new();
    let mut threads: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for s in &samples {
        let text = format!("{}", s.bt);
        let site = sample_site(&text);
        let thread = s.thread.clone().unwrap_or_else(|| "<unnamed>".into());
        let acc = sites.entry((thread.clone(), site)).or_default();
        acc.n += 1;
        acc.bytes += s.size as u64;
        if s.zeroed {
            acc.zeroed += 1;
            acc.zeroed_bytes += s.size as u64;
        }
        *threads.entry(thread).or_default() += 1;
    }
    let per_frame = |n: u64| n as f64 * every as f64 / frames.max(1) as f64;
    println!(
        "    alloc trace: {total} samples at 1/{every} ({} estimated allocations, {dropped} dropped) \
         over {frames} frames",
        per_frame(total).round() as u64
    );
    let mut order: Vec<_> = threads.into_iter().collect();
    order.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (name, n) in &order {
        println!(
            "      thread {:>10.1}/frame {:5.1}%  {name}",
            per_frame(*n),
            100.0 * *n as f64 / total.max(1) as f64
        );
    }
    // Per-thread call sites: a compose-path allocation and a 1 Hz sampler's allocations are both
    // "per frame" once divided by the frame count, and only the thread tells them apart.
    let mut json_rows = Vec::new();
    for (thread, thread_n) in order {
        let mut rows: Vec<(String, Acc)> = sites
            .iter()
            .filter(|(key, _)| key.0 == thread)
            .map(|(key, acc)| {
                (
                    key.1.clone(),
                    Acc {
                        n: acc.n,
                        bytes: acc.bytes,
                        zeroed: acc.zeroed,
                        zeroed_bytes: acc.zeroed_bytes,
                    },
                )
            })
            .collect();
        rows.sort_by_key(|a| std::cmp::Reverse(a.1.n));
        println!("      {thread}: {:.1}/frame total", per_frame(thread_n));
        for (site, acc) in rows.into_iter().take(14) {
            let avg = acc.bytes as f64 / acc.n.max(1) as f64;
            println!(
                "        {:>7.1}/frame avg {avg:.0} B{}  {site}",
                per_frame(acc.n),
                if acc.zeroed > 0 {
                    format!(
                        " ({} zeroed, {:.1} MB/frame)",
                        acc.zeroed,
                        per_frame(acc.zeroed_bytes) / (1024.0 * 1024.0)
                    )
                } else {
                    String::new()
                }
            );
            json_rows.push(json!({
                "thread": thread,
                "site": site,
                "perFrame": round2(per_frame(acc.n)),
                "sampled": acc.n,
                "avgBytes": round2(avg),
                "zeroedSamples": acc.zeroed,
            }));
        }
    }
    json!({
        "samples": total,
        "every": every,
        "dropped": dropped,
        "frames": frames,
        "sites": json_rows,
    })
}

fn main() {
    let args = parse_args(std::env::args().skip(1));
    let secs = args.secs;
    let gpu = args.gpu;
    // R8's instrument: count every allocation in the measured window (off unless asked).
    let counting = std::env::var_os("FERROUS_BENCH_ALLOC").is_some_and(|v| v != "0");
    if counting {
        COUNTING.store(true, Ordering::Relaxed);
    }
    // Attribution: `FERROUS_BENCH_ALLOC_TRACE=1` samples every 32nd allocation of the measured
    // window; `=<n>` samples every nth. Off by default (a backtrace per sample is ~20 us).
    let trace_every = std::env::var("FERROUS_BENCH_ALLOC_TRACE")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|n| if n == 1 { 32 } else { n })
        .filter(|n| *n > 0)
        .unwrap_or(0);
    let warmup_secs = args.warmup_secs;
    let scene = args.scene.as_str();
    // This bench prints the compose pass GPU time, so it is a stats consumer: turn timestamp
    // collection on at startup (P1-4's gate is off by default; the engine reads this once). An
    // explicit `FERROUS_GPU_STATS=0` is respected, so the gate can be A/B measured in one build.
    if gpu && std::env::var_os("FERROUS_GPU_STATS").is_none() {
        std::env::set_var("FERROUS_GPU_STATS", "1");
    }
    // Keep the engine's own log for this run: the `perf:` summary carries the per-consumer NV12
    // counter (E10) next to the `pipe/frame` counters the row prints. `logging::init` is idempotent
    // and silently no-ops if the file cannot be opened.
    let _ = ferrous_engine::logging::init();
    let heavy = scene == "heavy";
    // 4K canvas -> 1080p output: the shape P0-6 changes, kept here so the pipeline counters can
    // show the compose pass and copy cost at both ends of that decision. `encode4k` is the same 4K
    // canvas with the *in-process* encoder on it, which is the shape that still forces the canvas
    // back to base (E2 in `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`).
    //
    // `encode4kfile` is `encode4k` with a **file** output instead of the UDP stream: same 4K canvas,
    // same 1080p60 in-process NVENC, same fixed rate. It exists so E2's picture can be compared
    // across builds (`before.mp4` from today's forced 4K canvas, `after.mp4` from the shrunk one) —
    // a stream the row drains itself cannot be captured for SSIM/VMAF.
    let encode4k_file = scene == "encode4kfile";
    // E2's full-fill shape: the encoder row and the moving full-canvas scene in one row.
    let encode4k_moving = scene == "encode4kheavy";
    // Its counterfactual: the same full-canvas scene and in-process stream at a 1080p canvas.
    let encode_heavy = scene == "encodeheavy";
    // E10's row: the duplicate-conversion shape. A 1080p canvas with **one in-process NVENC
    // recording and one FFmpeg (libx264) destination at the same size**: the encoder converts the
    // canvas BGRA to its NV12 ring, and the compositor's NV12 pass converts the same canvas for the
    // destination. `nv12 consumers/frame` in the perf line shows both.
    let encode_mixed = scene == "encode-mixed";
    let encode4k = scene == "encode4k" || encode4k_file || encode4k_moving;
    let uhd = scene == "4k" || encode4k;
    // Mostly-static canvases (B4/B3) and the encoder variants, all with one small moving box.
    let static_mix = matches!(
        scene,
        "static" | "filters" | "encode" | "encode4k" | "encode4kfile" | "encode-mixed" | "prefix"
    );
    // R5's row: the `static` layout with its bottom layer toggled every frame, so the prefix plan
    // changes every frame and the cache rebuilds every frame (the worst case the allocation churn
    // was paid at).
    let prefix_row = scene == "prefix";
    let filtered = scene == "filters";
    // The occlusion cull's row: N full-canvas filtered layers under one provably opaque cover.
    let occl = scene == "occl";
    // FILTERS-AB's row: one filtered item in its own scene, compared through the preview target.
    let ab = scene == "filters-ab";
    let encode = matches!(
        scene,
        "encode" | "encode4k" | "encode4kfile" | "encode4kheavy" | "encodeheavy" | "encode-mixed"
    );
    // Studio mode's row: the light layout on air, a second scene in the preview pane, held.
    let studio = scene == "studio";
    // The program ring's row (AUDIT-RENDER-PIPELINE R1/R2): the target the shell's Preview dock
    // consumes, at `FERROUS_BENCH_RING_FPS` (default 30) on the 60 fps loop, held by one consumer,
    // with the CPU preview off — so the ring is the program picture's only consumer and the rate
    // gate is allowed to skip compositions, not just publications.
    let ring = scene == "ring";
    // R3's row: the `light` layout with a luma wipe between its program scene and a second, shifted
    // copy of it. The programme scene is flipped every 200 ms while the row runs (a transition only
    // starts on a programme change), so the measured window is almost all transition frames.
    let luma_row = scene == "luma";
    // Projector rows: N distinct-scene projectors, the idle shape, or the multiview grid.
    let projector = projector_row(scene);
    // Multiview tier (b): the grid row. `FERROUS_BENCH_MV=off` is the same layout with the dock
    // closed (no request, no ring, no composes) — the baseline each gate is measured against.
    let mv = scene == "multiview";
    // The preview-only row: the `light` layout with the preview as the only consumer. `preview-base`
    // requests the program ring as well, which keeps the canvas at the base size (a ring is a
    // base-size consumer), so the preview pass is a real downsample instead of a 1:1 copy.
    let preview_row = scene == "preview" || scene == "preview-base";
    let preview_base = scene == "preview-base";
    let preview_width: u32 = std::env::var("FERROUS_BENCH_PREVIEW_WIDTH")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| (16..=3840).contains(v))
        .unwrap_or(if preview_row { 480 } else { 1280 });
    let preview_cap_fps: u32 = std::env::var("FERROUS_BENCH_PREVIEW_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mv_off = std::env::var("FERROUS_BENCH_MV").is_ok_and(|v| v == "off");
    let mv_tiles: u32 = std::env::var("FERROUS_BENCH_MV_TILES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| (1..=36).contains(v))
        .unwrap_or(9);
    let mv_columns: u32 = std::env::var("FERROUS_BENCH_MV_COLUMNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| (1..=6).contains(v))
        .unwrap_or(3);
    let mv_rows = mv_tiles.div_ceil(mv_columns);
    // The design's tile picture: `canvas_width / 4` (the reduction the area-average kernel covers).
    let mv_tile_w: u32 = std::env::var("FERROUS_BENCH_MV_TILE_W")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| (16..=4096).contains(v))
        .unwrap_or(if uhd { 960 } else { 480 });
    let (base_w, base_h) = if uhd { (3840, 2160) } else { (1920, 1080) };
    // `FERROUS_BENCH_BASE=2560x1440` overrides the canvas the layout rows are built on, so the
    // same row can be priced at a second resolution without a second row. The 4K rows keep their
    // own size unless this is set, and nothing else changes shape.
    let (base_w, base_h) = std::env::var("FERROUS_BENCH_BASE")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
            (w >= 16 && h >= 16 && w % 2 == 0 && h % 2 == 0).then_some((w, h))
        })
        .unwrap_or((base_w, base_h));

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: base_w,
        base_height: base_h,
        output_width: 1920,
        output_height: 1080,
        fps: 60,
        renderer: if gpu {
            RendererMode::Auto
        } else {
            RendererMode::Cpu
        },
        vertical: heavy.then_some((1080, 1920)),
        conversion: Default::default(),
        gpu_priority: false,
        // The encode scene's whole point: an in-process NVENC session fed one canvas copy/frame.
        zero_copy_encoding: encode,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    // The 4k shape includes a 1080p encoder output: without one the only consumer is the 1280
    // preview, and P0-6 would (correctly) compose at 1280x720. Recording exercises the real shape.
    // `encode4k` gets its 1080p output from the stream instead (see `stream` below).
    let record_dir = if encode4k {
        encode4k_file
    } else if encode_heavy {
        false
    } else {
        uhd || encode
    }
    .then(|| {
        let name = if encode && !encode4k && !encode_mixed {
            "ferrous-render-bench-encode"
        } else if encode4k_file {
            "ferrous-render-bench-encode4kfile"
        } else if encode_mixed {
            "ferrous-render-bench-encode-mixed"
        } else {
            "ferrous-render-bench-4k"
        };
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        settings.record.folder = dir.clone();
        dir
    });
    if encode {
        // `zero_copy_config` only takes the in-process path for an NVIDIA encoder with the
        // default (no custom) FFmpeg arguments.
        settings.record.encoder.encoder = "h264_nvenc".into();
        settings.record.encoder.preset = "p5".into();
        settings.stream.encoder.encoder = "h264_nvenc".into();
        settings.stream.encoder.preset = "p5".into();
    }
    // E2's picture comparison: the file row keeps the stream row's fixed rate so `before` and
    // `after` differ only by the compose size (and therefore by which filter does the scale).
    if encode4k_file {
        settings.record.encoder.rate_control = RateControl::Cbr;
        settings.record.encoder.bitrate_kbps = 6_000;
    }
    // E2's row: a 4K canvas with a 1080p60 in-process NVENC *stream* (live profile: no look-ahead,
    // no multipass, a 4-picture NV12 pool). UDP has no handshake, so the output keeps running for
    // the whole run; the row drains the socket itself so a full receive buffer can never
    // back-pressure the muxer. `encodeheavy` is the same stream shape at a 1080p canvas.
    let stream_row = (encode4k && !encode4k_file) || encode_heavy;
    let udp = (scene == "encode4k" || encode4k_moving || encode_heavy).then(StreamSink::bind);
    // E10's row: the recording above is the in-process encoder; this destination is an FFmpeg one at
    // the same size, so it reads the compositor's NV12 pass. Both convert one composed picture.
    let mixed_udp = encode_mixed.then(StreamSink::bind);
    if let Some(udp) = &mixed_udp {
        settings.destinations = vec![ferrous_core::StreamDestination {
            name: "ffmpeg NVENC 1080p (takes NV12)".into(),
            server: format!("udp://127.0.0.1:{}", udp.port),
            encoder: ferrous_core::EncoderSettings {
                // A hardware encoder so the FFmpeg output *takes the compositor's NV12* (`libx264`
                // needs planar yuv420p, so it would fall back to BGRA and hide the duplicate), and a
                // custom argument so `zero_copy_config` keeps it on the FFmpeg path instead of
                // sharing the recording's in-process session.
                encoder: "h264_nvenc".into(),
                preset: "p5".into(),
                custom_args: "-g 120".into(),
                ..ferrous_core::EncoderSettings::streaming_default()
            },
            ..Default::default()
        }];
    }
    if let Some(udp) = &udp {
        settings.stream.server = format!("udp://127.0.0.1:{}", udp.port);
        settings.stream.key.clear();
        settings.stream.encoder.rate_control = RateControl::Cbr;
        settings.stream.encoder.bitrate_kbps = 6_000;
    }
    // What the row is, in one line, printed next to the counters and carried in the JSON. Built from
    // the settings that were actually applied (not restated here), so it cannot drift from them.
    let encode_shape = encode.then(|| {
        let e = if stream_row {
            &settings.stream.encoder
        } else {
            &settings.record.encoder
        };
        let rate = match e.rate_control {
            RateControl::Cbr => format!("CBR {} kbps", e.bitrate_kbps),
            RateControl::Vbr => format!("VBR {} kbps", e.bitrate_kbps),
            RateControl::Quality => format!("quality {}", e.quality),
            RateControl::Cqp => format!("CQP {}", e.quality),
        };
        format!(
            "{} {}x{} -> {}x{} {} p{}, {} fps, {rate}, {} profile (zero copy)",
            if stream_row { "STREAM" } else { "RECORD" },
            base_w,
            base_h,
            settings.video.output_width,
            settings.video.output_height,
            e.encoder,
            e.preset,
            settings.video.fps,
            if stream_row { "live" } else { "record" },
        )
    });
    if heavy {
        settings.links = vec![LinkOutputSettings {
            enabled: true,
            name: "bench".into(),
            target: LinkSourceTarget::Program,
            codec: LinkCodec::Jpeg {
                quality: 85,
                full_chroma: false,
            },
            width: 1280,
            height: 720,
            fps: 0,
            port: 0,
            pin: String::new(),
            audio: false,
            ..Default::default()
        }];
    }
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    // The one item the static/filters/encode scenes animate (`u64::MAX` = none).
    let mut movers: Vec<u64> = Vec::new();
    // `filters` off-canvas A/B: the animation loop below would otherwise move the box back on.
    let mut filter_offscreen = false;
    // The `prefix` row hides and shows this item every frame (the prefix plan's bottom layer).
    let mut prefix_bottom: Option<u64> = None;
    if occl {
        // The occlusion cull's row. Bottom-up: N full-canvas filtered layers (each a dynamic
        // TestPattern, so every one runs its chain every frame and none is prefix-baked), one
        // provably opaque full-canvas cover above them all, and one small moving box above the cover
        // so the frame is still composed every tick.
        let lut = std::env::temp_dir().join("ferrous-render-bench-lut.cube");
        if let Err(e) = write_identity_lut(&lut) {
            eprintln!("occl bench: could not write the LUT ({e}); using two filters");
        }
        let n: usize = std::env::var("FERROUS_BENCH_OCCLUDED_LAYERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|v: &usize| (1..=32).contains(v))
            .unwrap_or(1);
        for i in 0..n {
            let id = scenes.add_item(
                format!("Filtered {}", i + 1),
                SourceConfig::TestPattern {
                    width: base_w,
                    height: base_h,
                },
            );
            if let Some(item) = scenes
                .current_scene_mut()
                .items
                .iter_mut()
                .find(|item| item.id == id)
            {
                item.video_filters = filtered_chain(&lut, 0.05);
            }
        }
        let cover = std::env::var("FERROUS_BENCH_OCCLUDER").unwrap_or_else(|_| "color".into());
        // The cover's own id and the transform tweaks the exclusion rows need.
        let mut cover_id = None;
        match cover.as_str() {
            // No cover: the control (nothing can be culled).
            "none" => {}
            // A cover that only reaches over the top-left quarter: the layers stick out, so nothing
            // is provably hidden and the row must be counter-identical to `none`.
            "half" => {
                cover_id = Some(scenes.add_item(
                    "Cover",
                    SourceConfig::Color {
                        bgra: [18, 22, 30, 255],
                        width: base_w / 2,
                        height: base_h / 2,
                    },
                ));
            }
            // A full-canvas cover with one alpha byte below 255: not provably opaque, kept.
            "alpha" => {
                cover_id = Some(scenes.add_item(
                    "Cover",
                    SourceConfig::Color {
                        bgra: [18, 22, 30, 254],
                        width: base_w,
                        height: base_h,
                    },
                ));
            }
            // A full-canvas opaque cover with `Multiply`: mixes with what is under it, kept.
            "multiply" | "pattern-multiply" => {
                cover_id = Some(scenes.add_item(
                    "Cover",
                    if cover.starts_with("pattern") {
                        SourceConfig::TestPattern {
                            width: base_w,
                            height: base_h,
                        }
                    } else {
                        SourceConfig::Color {
                            bgra: [18, 22, 30, 255],
                            width: base_w,
                            height: base_h,
                        }
                    },
                ));
            }
            "pattern" => {
                // A live, opaque cover: a new buffer every frame, so the alpha proof is a scan
                // per frame (the cull's own cost, for the A/B).
                cover_id = Some(scenes.add_item(
                    "Cover",
                    SourceConfig::TestPattern {
                        width: base_w,
                        height: base_h,
                    },
                ));
            }
            _ => {
                // One still opaque frame: the proof is scanned once and memoised.
                cover_id = Some(scenes.add_item(
                    "Cover",
                    SourceConfig::Color {
                        bgra: [18, 22, 30, 255],
                        width: base_w,
                        height: base_h,
                    },
                ));
            }
        }
        if cover.contains("multiply") {
            if let Some(item) = cover_id.and_then(|id| {
                scenes
                    .current_scene_mut()
                    .items
                    .iter_mut()
                    .find(|item| item.id == id)
            }) {
                item.transform.blend = ferrous_core::BlendMode::Multiply;
            }
        }
        let hud = scenes.add_item(
            "Hud",
            SourceConfig::TestPattern {
                width: 320,
                height: 180,
            },
        );
        // A filtered overlay on top of the cover: it keeps the frame a full compose (a filtered
        // layer is not damage-tile safe), so `layer draws` stays one draw per layer and the
        // composite's whole cost is paid and measured in both halves of the A/B.
        if let Some(item) = scenes
            .current_scene_mut()
            .items
            .iter_mut()
            .find(|item| item.id == hud)
        {
            item.video_filters = filtered_chain(&lut, 0.05);
        }
        let (x, y) = box_position(0.0, (base_w, base_h));
        place(&mut scenes, hud, x, y);
        movers.push(hud);
    } else if static_mix {
        // Bottom-up: a still full-canvas colour (the prefix's main layer), a still colour strip,
        // a still text overlay, then the only thing that changes: the small box.
        let bg = scenes.add_item(
            "Bg",
            SourceConfig::Color {
                bgra: [24, 28, 40, 255],
                width: base_w,
                height: base_h,
            },
        );
        if prefix_row {
            prefix_bottom = Some(bg);
        }
        let strip = scenes.add_item(
            "Strip",
            SourceConfig::Color {
                bgra: [40, 96, 160, 255],
                width: 480,
                height: 56,
            },
        );
        place(&mut scenes, strip, 48.0, 36.0);
        let label = scenes.add_item(
            "Text",
            SourceConfig::Text {
                text: "Ferrous benchmark".into(),
                from_file: None,
                font: String::new(),
                size: 48.0,
                bgra: [255, 255, 255, 255],
                outline: ([0, 0, 0, 255], 2),
                background: [0, 0, 0, 0],
                align: TextAlign::Left,
                wrap_width: 0,
            },
        );
        place(&mut scenes, label, 48.0, 108.0);
        let mov = scenes.add_item(
            "Box",
            SourceConfig::TestPattern {
                width: 320,
                height: 180,
            },
        );
        let (x, y) = box_position(0.0, (base_w, base_h));
        place(&mut scenes, mov, x, y);
        movers.push(mov);
        if filtered {
            // Three built-in GPU filters: two stateless colour passes and a real `.cube` LUT.
            let lut = std::env::temp_dir().join("ferrous-render-bench-lut.cube");
            if let Err(e) = write_identity_lut(&lut) {
                eprintln!("filters bench: could not write the LUT ({e}); using two filters");
            }
            // The filter-cost row's shape. Defaults reproduce the row the GPU-pass audit measured
            // (one chain of three pointwise steps on the moving box); the knobs exist so the
            // pass *count* can be measured instead of argued:
            //   FERROUS_BENCH_FILTER_CHAIN    steps in one chain (1, 3, 6) - fusion keeps 1 pass
            //   FERROUS_BENCH_FILTER_LAYERS   filtered layers (1, 3, 6) - one pass each
            //   FERROUS_BENCH_FILTER_IDENTITY untouched defaults - must cost 0 passes
            //   FERROUS_BENCH_FILTER_OFFSCREEN filtered layers fully off the canvas - 0 passes
            let chain_n: usize = std::env::var("FERROUS_BENCH_FILTER_CHAIN")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v: &usize| (1..=8).contains(v))
                .unwrap_or(3);
            let layers_n: usize = std::env::var("FERROUS_BENCH_FILTER_LAYERS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v: &usize| (1..=6).contains(v))
                .unwrap_or(1);
            let identity =
                std::env::var_os("FERROUS_BENCH_FILTER_IDENTITY").is_some_and(|v| v != "0");
            let offscreen =
                std::env::var_os("FERROUS_BENCH_FILTER_OFFSCREEN").is_some_and(|v| v != "0");
            filter_offscreen = offscreen;
            let chain = filtered_chain_n(&lut, 0.05, chain_n, identity);
            if let Some(i) = scenes
                .current_scene_mut()
                .items
                .iter_mut()
                .find(|i| i.id == mov)
            {
                i.video_filters = chain.clone();
            }
            // More filtered layers: full-canvas sources, so each pass is at the canvas size the
            // gaming case actually filters (a 1080p game layer), not the box's 320x180. They sit
            // above the moving box, i.e. outside the B4 prefix, so every one is filtered per frame.
            // `FERROUS_BENCH_FILTER_UNDER=1` instead puts still (Color) copies *below* the moving
            // box, where the static prefix can bake them: the same chains, the same layer count,
            // filtered once per prefix build instead of once per frame.
            let under = std::env::var_os("FERROUS_BENCH_FILTER_UNDER").is_some_and(|v| v != "0");
            for k in 1..layers_n {
                let id = if under {
                    let id = scenes.add_item(
                        format!("Filtered still {}", k + 1),
                        SourceConfig::Color {
                            bgra: [24, 28, 40, 255],
                            width: base_w,
                            height: base_h,
                        },
                    );
                    // Bottom of the draw order: below the moving box, where the prefix can hold it.
                    let scene = scenes.current_scene_mut();
                    if let Some(pos) = scene.items.iter().position(|i| i.id == id) {
                        let item = scene.items.remove(pos);
                        scene.items.insert(0, item);
                    }
                    id
                } else {
                    scenes.add_item(
                        format!("Filtered {}", k + 1),
                        SourceConfig::TestPattern {
                            width: base_w,
                            height: base_h,
                        },
                    )
                };
                if offscreen {
                    place(&mut scenes, id, -4096.0, -4096.0);
                }
                if let Some(i) = scenes
                    .current_scene_mut()
                    .items
                    .iter_mut()
                    .find(|i| i.id == id)
                {
                    i.video_filters = chain.clone();
                }
            }
            if offscreen {
                place(&mut scenes, mov, -4096.0, -4096.0);
            }
            println!(
                "    filters: {} filtered layer(s), {} step(s) per chain{}, offscreen={} \
                 (compose width is FERROUS_BENCH_PREVIEW_WIDTH)",
                layers_n,
                chain.len(),
                if identity { " (all identity)" } else { "" },
                offscreen
            );
        }
    } else {
        scenes.add_item(
            "Game",
            SourceConfig::TestPattern {
                width: base_w,
                height: base_h,
            },
        );
        let cam = scenes.add_item(
            "Cam",
            SourceConfig::TestPattern {
                width: 640,
                height: 360,
            },
        );
        scenes.add_item(
            "Text",
            SourceConfig::Text {
                text: "Ferrous benchmark".into(),
                from_file: None,
                font: String::new(),
                size: 48.0,
                bgra: [255, 255, 255, 255],
                outline: ([0, 0, 0, 255], 2),
                background: [0, 0, 0, 0],
                align: TextAlign::Left,
                wrap_width: 0,
            },
        );
        if let Some(i) = scenes
            .current_scene_mut()
            .items
            .iter_mut()
            .find(|i| i.id == cam)
        {
            i.transform = Transform {
                x: base_w as f32 - 540.0,
                y: base_h as f32 - 320.0,
                scale_x: 0.8,
                scale_y: 0.8,
                ..Default::default()
            };
        }
    }
    if studio {
        // The preview scene: a second, independent scene with the same number of layers as the
        // program's, so the added compose is comparable (the prediction in
        // `docs/archive/PLAN-STUDIO-RENDER.md` §8.2 uses a scene of the same layer count).
        // `FERROUS_BENCH_STUDIO_SHARE=1` instead makes the preview scene two clones of the program's
        // sources: the same frames, no extra capture or upload — the "webcam in both scenes" case
        // that isolates the compose from the preview scene's own source work.
        let share = std::env::var_os("FERROUS_BENCH_STUDIO_SHARE").is_some_and(|v| v != "0");
        let program = scenes.current_scene_mut();
        program.name = "Program".into();
        let mut preview = ferrous_core::Scene::new("Preview");
        preview.items = program
            .items
            .iter()
            .map(|item| {
                let mut copy = item.clone();
                copy.id = item.id.wrapping_add(1000);
                if share {
                    copy.source = SourceConfig::Clone { source: item.id };
                } else {
                    copy.transform.x += 64.0;
                }
                copy
            })
            .collect();
        scenes.scenes.push(preview);
        scenes.current = 0;
    } else if mv {
        // Multiview tier (b): nine distinct scenes, one item each, at nine different sizes so every
        // tile's picture is a different picture (a grid where every tile showed the same scene could
        // not tell tier (b) from tier (a)). The program keeps the `light` layout, so this row's
        // program columns are comparable with `light`.
        scenes.current_scene_mut().name = "Program".into();
        for index in 0..mv_tiles {
            scenes
                .scenes
                .push(ferrous_core::Scene::new(format!("Tile {}", index + 1)));
            let pane = scenes.scenes.len() - 1;
            let width = 320 + 32 * index;
            let height = (width * 9 / 16) & !1;
            scenes.add_item_to(
                pane,
                format!("TileSource {}", index + 1),
                SourceConfig::TestPattern { width, height },
            );
        }
        scenes.current = 0;
    } else if let Some(row) = projector.filter(|row| !row.multiview) {
        // One distinct scene per requested projector, each a copy of the program's layer set so
        // the compose cost is comparable (DESIGN-PROJECTOR §5: one scene compose at canvas size
        // per projector). Only scene 1 can be composed today (the preview target is the one extra
        // distinct-scene ring); the rest are configured so the row keeps its shape when the
        // `scene:{name}` targets land.
        let program = scenes.current_scene_mut();
        program.name = "Program".into();
        let items: Vec<_> = program.items.clone();
        for index in 0..row.requested {
            let mut projected = ferrous_core::Scene::new(format!("Projected {}", index + 1));
            projected.items = items
                .iter()
                .map(|item| {
                    let mut copy = item.clone();
                    copy.id = item.id.wrapping_add(1000 * (index as u64 + 1));
                    copy.transform.x += 64.0 * (index as f32 + 1.0);
                    copy
                })
                .collect();
            scenes.scenes.push(projected);
        }
        scenes.current = 0;
    } else if luma_row {
        // R3's row: the `light` layout on air plus a second scene (the same layers, shifted) and a
        // luma wipe between them. `light` is the no-transition baseline; the difference is one mix
        // pass, two scratch pictures and the mask.
        let program = scenes.current_scene_mut();
        program.name = "Program".into();
        let items: Vec<_> = program.items.clone();
        let mut incoming = ferrous_core::Scene::new("Incoming");
        incoming.items = items
            .iter()
            .map(|item| {
                let mut copy = item.clone();
                copy.id = item.id.wrapping_add(1000);
                copy.transform.x += 64.0;
                copy
            })
            .collect();
        scenes.scenes.push(incoming);
        scenes.current = 0;
        scenes.transition = Transition {
            volume: 1.0,
            kind: TransitionKind::Luma {
                wipe: "linear-h".into(),
                image: None,
                softness: 0.08,
                invert: false,
            },
            duration_ms: 400,
        };
    }
    // FILTERS-AB: the compared item, in a second scene so the program keeps the `light` layout the
    // other rows are measured against. Its *applied* chain is the document's; the request carries a
    // slightly different *staged* chain (the pane is editing it), which is what the second filter
    // chain and the memo serial exist for.
    let mut ab_item: u64 = 0;
    let mut ab_staged: Vec<Filter<VideoFilter>> = Vec::new();
    if ab {
        let lut = std::env::temp_dir().join("ferrous-render-bench-lut.cube");
        if let Err(e) = write_identity_lut(&lut) {
            eprintln!("filters-ab bench: could not write the LUT ({e}); using two filters");
        }
        scenes.current_scene_mut().name = "Program".into();
        scenes.scenes.push(ferrous_core::Scene::new("FilterAb"));
        let pane = scenes.scenes.len() - 1;
        ab_item = scenes.add_item_to(
            pane,
            "AbSource",
            SourceConfig::TestPattern {
                width: 320,
                height: 180,
            },
        );
        if let Some(item) = scenes.scenes[pane]
            .items
            .iter_mut()
            .find(|i| i.id == ab_item)
        {
            item.video_filters = filtered_chain(&lut, 0.05);
        }
        ab_staged = filtered_chain(&lut, 0.15);
        scenes.current = 0;
    }
    let engine = Engine::start(settings, scenes.clone());
    let _record = record_dir
        .as_ref()
        .and_then(|_| match engine.start_recording() {
            Ok(p) => {
                if encode4k_file {
                    // The picture before/after E2 compares: same canvas, same encoder, same rate.
                    println!(
                        "    encode4kfile: recording to {} (the scene's 10 s at the settings above)",
                        p.display()
                    );
                }
                Some(p)
            }
            Err(e) => {
                if encode {
                    eprintln!(
                        "encode bench: the in-process NVENC session did not start ({e:#}); \
                         running the static layout only (sessions stay 0)"
                    );
                } else {
                    eprintln!("4k bench: could not start the 1080p recording: {e:#}");
                }
                None
            }
        });
    // `encode4k`'s output instead: one 1080p60 live-profile stream of the 4K canvas. A failed start
    // is reported the same way (the row then measures the static layout with `sessions 0`).
    let _stream = udp.as_ref().and_then(|udp| match engine.start_streaming() {
        Ok(()) => Some(udp.port),
        Err(e) => {
            eprintln!(
                "encode4k bench: the in-process NVENC stream did not start ({e:#}); \
                     running the static layout only (sessions stay 0)"
            );
            None
        }
    });
    // E10: start the FFmpeg destination next to the in-process recording. A failed start is reported
    // the same way; the duplicate only exists while both run.
    let _mixed = mixed_udp
        .as_ref()
        .and_then(|udp| match engine.start_streaming() {
            Ok(()) => Some(udp.port),
            Err(e) => {
                eprintln!(
                    "encode-mixed bench: the FFmpeg destination did not start ({e:#}); \
                 only the in-process recording runs"
                );
                None
            }
        });
    if encode_mixed {
        // The row's shape is only the shape while both outputs run: say so in the row's own output.
        println!(
            "    encode-mixed: in-process NVENC recording + an FFmpeg NVENC destination at the same \
             size (both convert one canvas)"
        );
    }
    // R9's idle row: `FERROUS_BENCH_IDLE=1` leaves the program with no consumer at all (no preview,
    // no ring, no output), which is the loop shape the encoder poll and the VRAM walk must cost
    // nothing in. Compare its `work mean` and the `encoder polls`/`vram walks` counters.
    let idle_row = std::env::var_os("FERROUS_BENCH_IDLE").is_some_and(|v| v != "0");
    // A/B for vertical demand: `FERROUS_BENCH_VERTICAL_PREVIEW=0` leaves the vertical canvas
    // configured (`heavy`) but gives it no dock/output/ring consumer.
    let vertical_preview =
        std::env::var_os("FERROUS_BENCH_VERTICAL_PREVIEW").is_none_or(|v| v.is_empty() || v != "0");
    // R5's transition A/B: `luma` flips the programme every 200 ms so a wipe is always playing;
    // `FERROUS_BENCH_TRANSITION_HOLD=1` configures the same 400 ms wipe and never changes scene, so
    // the row measures "a transition is set in Settings and nobody pressed anything".
    let transition_hold =
        std::env::var_os("FERROUS_BENCH_TRANSITION_HOLD").is_some_and(|v| v != "0");
    // The compose size with no output is the largest consumer's (`compose_size`), so the preview
    // width is the knob that puts the whole row at 1280x720 (default) or 1920x1080. Named apart from
    // the preview row's own `preview_width` above: that one is the pane the preview pass downsamples
    // to (480 by default), this one is the engine's preview config for the ordinary scenes.
    let preview_config_width: u32 = std::env::var("FERROUS_BENCH_PREVIEW_WIDTH")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| (16..=4096).contains(v))
        .unwrap_or(1280);
    engine.set_preview_config(PreviewConfig {
        enabled: !idle_row,
        main: true,
        vertical: vertical_preview,
        max_fps: if preview_row { preview_cap_fps } else { 0 },
        width: preview_config_width,
        vertical_width: 540,
    });
    // The program ring's row (R1/R2): the CPU preview is off (the ring is the pane's source, which
    // is what the shell does once the ring is live), the program target is enabled at
    // `FERROUS_BENCH_RING_FPS`, and one consumer is held for the whole run so the ring is the
    // program picture's only consumer.
    let ring_fps: u32 = std::env::var("FERROUS_BENCH_RING_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| *v > 0)
        .unwrap_or(30);
    let mut ring_lease: Option<ferrous_engine::SharedPreview> = None;
    if ring {
        engine.set_preview_config(PreviewConfig {
            enabled: false,
            main: false,
            vertical: false,
            max_fps: 0,
            width: 1280,
            vertical_width: 540,
        });
        engine.set_shared_target(
            CanvasTarget::Program,
            Some(SharedPreviewConfig {
                width: 0,
                height: 0,
                format: SharedPreviewFormat::Bgra8,
                max_fps: ring_fps,
                consumers: 1,
            }),
        );
        let wait = Instant::now();
        while wait.elapsed() < Duration::from_secs(10) {
            if let Some(preview) = engine.acquire_shared_target(CanvasTarget::Program) {
                println!(
                    "ring bench: program target generation {} at {}x{}, {ring_fps} fps requested, \
                     one consumer, CPU preview off",
                    preview.generation, preview.width, preview.height
                );
                ring_lease = Some(preview);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if ring_lease.is_none() {
            eprintln!(
                "ring bench: the program target did not publish a ring; the row measures the \
                 program with the CPU preview off (shared target unavailable)"
            );
        }
    }
    // `preview-base`: the ring is requested **as well as** the CPU preview, so the canvas is kept
    // at the base size (a ring is a base-size consumer) and the preview pass has to downsample. The
    // ring's own price is one canvas→slot copy per frame on the copy engine; it is the same in the
    // `ring` row, which is what lets the preview pass be isolated by subtraction.
    let mut preview_ring_lease: Option<ferrous_engine::SharedPreview> = None;
    if preview_base {
        engine.set_shared_target(
            CanvasTarget::Program,
            Some(SharedPreviewConfig {
                width: 0,
                height: 0,
                format: SharedPreviewFormat::Bgra8,
                max_fps: 60,
                consumers: 1,
            }),
        );
        let wait = Instant::now();
        while wait.elapsed() < Duration::from_secs(10) {
            if let Some(preview) = engine.acquire_shared_target(CanvasTarget::Program) {
                println!(
                    "preview-base: program ring generation {} at {}x{}, one consumer; the canvas \
                     stays at the base size and the preview pass downsamples to {preview_width} px",
                    preview.generation, preview.width, preview.height
                );
                preview_ring_lease = Some(preview);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if preview_ring_lease.is_none() {
            eprintln!(
                "preview-base: the program ring did not publish; the row measures the preview-only \
                 shape (compose at the preview width)"
            );
        }
    }
    // R13's row: `FERROUS_BENCH_RING_AUX=1` attaches the source projector's aux compose (one scene
    // item alone, every 33 ms, on this same compositor) to the ring row — the shape where an aux
    // composition lands on the program canvas between the ring's frames. Without it, nothing else
    // composes on that compositor and the audit's still-open half (the aux compose invalidating the
    // program's B3/B4 state) cannot be seen.
    let ring_aux = std::env::var_os("FERROUS_BENCH_RING_AUX").is_some_and(|v| v != "0");
    if ring_aux {
        if let Some(item) = scenes.current_scene().items.first() {
            engine.watch_source(Some(item.id));
            println!(
                "ring-aux: watching item {} (the source projector's 33 ms aux compose on the program \
                 compositor)",
                item.id
            );
        }
    }
    // Studio mode: the preview target's ring at 30 fps, the preview scene selected, and one
    // consumer held for the whole run (a target nobody holds is not composed).
    // `FERROUS_BENCH_STUDIO_HOLD=0` enables the target and studio mode but holds nothing, so the
    // run shows the "nobody displays the pane" cost (no preview compose at all).
    let hold = std::env::var_os("FERROUS_BENCH_STUDIO_HOLD").is_none_or(|v| v != "0");
    let preview_fps: u32 = std::env::var("FERROUS_BENCH_STUDIO_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| *v > 0)
        .unwrap_or(30);
    let _studio_lease = if studio {
        engine.set_shared_target(
            CanvasTarget::Preview,
            Some(SharedPreviewConfig {
                width: 0,
                height: 0,
                format: SharedPreviewFormat::Bgra8,
                max_fps: preview_fps,
                consumers: 1,
            }),
        );
        engine.set_studio_scene(Some(1));
        let wait = Instant::now();
        let mut lease = None;
        if hold {
            while wait.elapsed() < Duration::from_secs(10) {
                if let Some(preview) = engine.acquire_shared_target(CanvasTarget::Preview) {
                    println!(
                        "studio bench: preview target generation {} at {}x{}, {} fps requested, one consumer",
                        preview.generation, preview.width, preview.height, preview_fps
                    );
                    lease = Some(preview);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if lease.is_none() {
                eprintln!(
                    "studio bench: the preview target did not publish a ring; the run measures the \
                     program only (studio unavailable or no ring support)"
                );
            }
        } else {
            // The ring still publishes its first frame of the generation (so a pane could acquire
            // it); nothing else is composed because nobody holds it.
            while wait.elapsed() < Duration::from_secs(10)
                && engine.shared_target(CanvasTarget::Preview).is_none()
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        lease
    } else {
        None
    };
    // FILTERS-AB: the preview target at 30 fps, one consumer held, showing the one item — the pane's
    // shape. `FERROUS_BENCH_AB=off` is the pane closed (no ring, no request), `original` is the A
    // side, `filtered` (default) the B side. `FERROUS_BENCH_AB_HOLD=0` enables the ring and the
    // request but holds nothing: the "open, not displayed" state, which must compose nothing.
    let ab_mode = std::env::var("FERROUS_BENCH_AB").unwrap_or_else(|_| "filtered".to_string());
    let ab_side = match ab_mode.as_str() {
        "off" => None,
        "original" | "a" | "A" => Some(FilterPreviewSide::Original),
        _ => Some(FilterPreviewSide::Filtered),
    };
    let ab_hold = std::env::var_os("FERROUS_BENCH_AB_HOLD").is_none_or(|v| v != "0");
    let mut ab_lease: Option<ferrous_engine::SharedPreview> = None;
    if ab {
        if let Some(side) = ab_side {
            engine.set_shared_target(
                CanvasTarget::Preview,
                Some(SharedPreviewConfig {
                    width: 0,
                    height: 0,
                    format: SharedPreviewFormat::Bgra8,
                    max_fps: preview_fps,
                    consumers: 1,
                }),
            );
            engine.set_filter_preview(Some(FilterPreview {
                item_id: ab_item,
                chain: ab_staged.clone(),
                side,
                serial: 1,
            }));
            let wait = Instant::now();
            if ab_hold {
                while wait.elapsed() < Duration::from_secs(10) {
                    if let Some(preview) = engine.acquire_shared_target(CanvasTarget::Preview) {
                        println!(
                            "filters-ab bench: preview target generation {} at {}x{}, item {ab_item}, \
                             side {}, {} fps requested, one consumer",
                            preview.generation,
                            preview.width,
                            preview.height,
                            if side == FilterPreviewSide::Filtered {
                                "B (filtered)"
                            } else {
                                "A (original)"
                            },
                            preview_fps
                        );
                        ab_lease = Some(preview);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if ab_lease.is_none() {
                    eprintln!(
                        "filters-ab bench: the preview target did not publish a ring; the row \
                         measures the program only (no ring support or the request was refused)"
                    );
                }
            } else {
                while wait.elapsed() < Duration::from_secs(10)
                    && engine.shared_target(CanvasTarget::Preview).is_none()
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    // Projector rows: the distinct-scene projector is modelled by the preview target today. That
    // is the same compose shape the real target will use (one scene, canvas size, its own ring,
    // composed only while a consumer holds it), so the numbers survive the FFI landing; only the
    // target name changes (`scene:{name}`). `multiview` has no target at all and is not faked.
    //
    // The idle row is deliberately **not** modelled by an enabled-but-unheld ring: requesting a
    // ring sets `any_shared_wanted`, which forces the *program* compose to the base size even with
    // no consumer. That is a P0-6 interaction, not a projector compose, and it would make the
    // idle row look like it costs 2.25x the 1280x720 `light` compose. A shell with no projector
    // window open must not request a ring, so the flat row requests none.
    // `FERROUS_BENCH_PROJECTOR_PREWARM=1` measures the eager-ring shape separately (reported as
    // `prewarm=true`, not part of the flat gate).
    let projector_fps: u32 = std::env::var("FERROUS_BENCH_PROJECTOR_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| *v > 0)
        .unwrap_or(30);
    let projector_prewarm =
        std::env::var_os("FERROUS_BENCH_PROJECTOR_PREWARM").is_some_and(|v| v != "0");
    let mut projector_lease: Option<ferrous_engine::SharedPreview> = None;
    let mut projector_gpu_samples: Vec<f32> = Vec::new();
    let mut ab_gpu_samples: Vec<f32> = Vec::new();
    let mut mv_lease: Option<ferrous_engine::SharedPreview> = None;
    let mut mv_gpu_samples: Vec<f32> = Vec::new();
    let mut mv_requested = false;
    let mut mv_sheet: Option<(u32, u32)> = None;
    let mut mv_reason: Option<String> = None;
    if mv {
        // The dock open: one tile per scene, at the tile size the design asks for, at 30 fps, held by
        // one consumer for the whole run (a target nobody holds is not composed).
        let mut tiles = Vec::with_capacity(mv_tiles as usize);
        for index in 0..mv_tiles {
            tiles.push(ferrous_engine::MultiviewTileRequest {
                index,
                source: ferrous_engine::MultiviewTileSource::Scene(format!("Tile {}", index + 1)),
                fit: ferrous_engine::MultiviewFit::Contain,
                serial: 0,
            });
        }
        let grid = ferrous_engine::MultiviewGrid {
            tile_width: mv_tile_w,
            tile_height: 0,
            columns: mv_columns,
            rows: mv_rows,
            max_fps: 30,
            consumers: 1,
            tiles,
        };
        mv_sheet = grid.sheet_size((base_w, base_h));
        if !mv_off {
            mv_requested = true;
            engine.set_multiview_grid(Some(grid));
            let wait = Instant::now();
            while wait.elapsed() < Duration::from_secs(10) {
                if let Some(sheet) = engine.acquire_multiview_sheet() {
                    println!(
                        "multiview bench: sheet generation {} at {}x{}, {} tiles at {}x{}, {} fps requested, one consumer",
                        sheet.generation,
                        sheet.width,
                        sheet.height,
                        mv_tiles,
                        mv_sheet.map_or(0, |s| s.0 / mv_columns),
                        mv_sheet.map_or(0, |s| s.1 / mv_rows),
                        30
                    );
                    mv_lease = Some(sheet);
                    break;
                }
                mv_reason = engine.multiview_status().reason;
                std::thread::sleep(Duration::from_millis(20));
            }
            if mv_lease.is_none() {
                eprintln!(
                    "multiview bench: the tile sheet did not publish a ring ({}); the row measures \
                     the program only",
                    mv_reason.as_deref().unwrap_or("no ring")
                );
            }
        }
    }
    let mut projector_configured = false;
    if let Some(row) = projector.filter(|row| !row.multiview) {
        let request_ring = !row.idle || projector_prewarm;
        if request_ring {
            engine.set_shared_target(
                CanvasTarget::Preview,
                Some(SharedPreviewConfig {
                    width: 0,
                    height: 0,
                    format: SharedPreviewFormat::Bgra8,
                    max_fps: projector_fps,
                    consumers: 1,
                }),
            );
            // The preview target composes `studio_scene`; scene 1 is the first distinct projector
            // scene (scene 0 is the program).
            engine.set_studio_scene(Some(1));
        }
        let wait = Instant::now();
        if row.idle {
            if request_ring {
                // Eager variant: configured *and* a ring is requested, nothing displayed. The
                // engine publishes one frame of the generation so a window can acquire it, then
                // must compose nothing more.
                while wait.elapsed() < Duration::from_secs(10)
                    && engine.shared_target(CanvasTarget::Preview).is_none()
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                projector_configured = engine.shared_target(CanvasTarget::Preview).is_some();
                if !projector_configured {
                    eprintln!(
                        "projector bench: the preview-target stand-in did not publish a ring; the \
                         prewarm row cannot prove the no-compose rule (ring unsupported?)"
                    );
                }
            }
        } else {
            while wait.elapsed() < Duration::from_secs(10) {
                if let Some(preview) = engine.acquire_shared_target(CanvasTarget::Preview) {
                    println!(
                        "projector bench: modelled projector target = preview target, generation \
                         {} at {}x{}, {} fps requested, one consumer",
                        preview.generation, preview.width, preview.height, projector_fps
                    );
                    projector_configured = true;
                    projector_lease = Some(preview);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if projector_lease.is_none() {
                eprintln!(
                    "projector bench: the distinct-scene target did not publish a ring; this row \
                     measures the program only (shared target unavailable)"
                );
            }
        }
    }
    let _rx = heavy.then(|| {
        std::thread::sleep(Duration::from_millis(500));
        let port = engine.link_stats().first().map(|l| l.1).unwrap_or(47778);
        ferrous_link::LinkReceiver::start(
            &format!("127.0.0.1:{port}"),
            "",
            ferrous_encode::ffmpeg::locate(""),
            None,
        )
    });
    if warmup_secs > 0 {
        // `--warmup` (default 3 s, the value this bench used to hard-code) lets the caller decide
        // what is discarded before the counters are read.
        if luma_row && !transition_hold {
            wait_flipping(&engine, &mut scenes, warmup_secs);
        } else {
            std::thread::sleep(Duration::from_secs(warmup_secs));
        }
    }
    let (pipe_before, pipe_frames_before) = engine.pipeline_counters();
    // The measured window starts here: the allocation counters report the steady state, not the
    // process's startup (which is also kept, separately, as `ALLOCS_TOTAL`).
    let cpu_before = process_cpu_seconds();
    if counting {
        reset_allocs();
        if trace_every > 0 {
            TRACE_EVERY.store(trace_every, Ordering::Relaxed);
            TRACING.store(true, Ordering::Relaxed);
        }
    }
    let lag0 = engine.status().lagged_frames;
    if let Some(bottom) = prefix_bottom {
        // R5's row: hide/show the bottom layer every frame, so the prefix plan changes and the cache
        // rebuilds every frame (the worst case the 8.29 MB-per-build churn was paid at).
        let start = Instant::now();
        let mut hidden = false;
        while start.elapsed() < Duration::from_secs(secs) {
            hidden = !hidden;
            if let Some(item) = scenes
                .current_scene_mut()
                .items
                .iter_mut()
                .find(|i| i.id == bottom)
            {
                item.visible = !hidden;
            }
            engine.set_scenes(&scenes);
            std::thread::sleep(Duration::from_millis(16));
        }
    } else if static_mix || occl {
        // Push the box's new position like the UI does (a scene update per tick); the box's own
        // TestPattern animation makes each dynamic frame new even between updates.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            let (x, y) = box_position(start.elapsed().as_secs_f32(), (base_w, base_h));
            for id in &movers {
                if filter_offscreen {
                    place(&mut scenes, *id, -4096.0, -4096.0);
                } else {
                    place(&mut scenes, *id, x, y);
                }
            }
            engine.set_scenes(&scenes);
            std::thread::sleep(Duration::from_millis(16));
        }
    } else if projector_lease.is_some() {
        // Sample the side compose's own timestamp once per published slot while the run lasts.
        projector_gpu_samples = sample_side_gpu(&engine, secs);
    } else if ab_lease.is_some() {
        // The A/B pane's own compose: sampled per published slot, like a projector's.
        ab_gpu_samples = sample_side_gpu(&engine, secs);
    } else if mv_lease.is_some() {
        // The grid's own compose: sampled per published sheet, with the cells each pass drew.
        mv_gpu_samples = sample_multiview_gpu(&engine, secs);
    } else if luma_row {
        if transition_hold {
            // A transition is *configured* (`scenes.transition`, a 400 ms luma wipe) but the
            // programme never changes, so it never starts: the "configured, not playing" row.
            std::thread::sleep(Duration::from_secs(secs));
        } else {
            wait_flipping(&engine, &mut scenes, secs);
        }
    } else {
        std::thread::sleep(Duration::from_secs(secs));
    }
    let st = engine.status();
    let (pipe_after, pipe_frames_after) = engine.pipeline_counters();
    let ft = engine.frame_times();
    let n = (secs as usize * 60).min(ft.len());
    let ft = &ft[ft.len() - n..];
    let mut iv: Vec<f32> = ft.iter().map(|f| f.interval_ms).collect();
    let mut wk: Vec<f32> = ft.iter().map(|f| f.work_ms).collect();
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    let (imean, wmean) = (mean(&iv), mean(&wk));
    let isd = (iv.iter().map(|x| (x - imean).powi(2)).sum::<f32>() / iv.len() as f32).sqrt();
    let late = iv.iter().filter(|x| **x > 16.67 * 1.5).count();
    let frame_p99 = pct(&mut iv, 0.99);
    let frame_max = iv.last().copied().unwrap_or(0.0);
    let work_p95 = pct(&mut wk.clone(), 0.95);
    let work_p99 = pct(&mut wk.clone(), 0.99);
    wk.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let work_max = wk.last().copied().unwrap_or(0.0);
    let lagged = st.lagged_frames - lag0;
    println!(
        "{} {:<8} | {} | frame interval {imean:.2} ms (sd {isd:.2}, p99 {frame_p99:.1}, max {frame_max:.1}), >25ms: {late} | work mean {wmean:.2} p95 {work_p95:.2} p99 {work_p99:.2} max {work_max:.2} ms | lagged {lagged} | gpu resets {} cpu fallback {}",
        if gpu { "GPU" } else { "CPU" },
        scene,
        st.renderer,
        st.gpu_resets,
        st.gpu_cpu_fallback,
    );
    let mut stages_json: Map<String, Value> = Map::new();
    for (i, name) in FRAME_STAGES.iter().enumerate() {
        let mut v: Vec<f32> = ft.iter().map(|f| f.stages_ms[i]).collect();
        let m = mean(&v);
        let p99 = pct(&mut v, 0.99);
        let max = v.last().copied().unwrap_or(0.0);
        println!("    {name:<18} mean {m:6.2} ms  p99 {p99:6.2}  max {max:6.2}");
        stages_json.insert(
            (*name).to_string(),
            json!({ "meanMs": round3(m), "p99Ms": round3(p99), "maxMs": round3(max) }),
        );
    }
    let mut gpu_json = Value::Null;
    let mut gpu: Vec<f32> = ft.iter().filter_map(|f| f.gpu_ms).collect();
    if !gpu.is_empty() {
        let gpu_samples = gpu.len();
        let m = mean(&gpu);
        let p95 = pct(&mut gpu, 0.95);
        let max = gpu.last().copied().unwrap_or(0.0);
        println!(
            "    {:<18} mean {m:6.2} ms  p95 {p95:6.2}  max {max:6.2}",
            "compose GPU",
        );
        gpu_json = json!({
            "meanMs": round3(m),
            "p95Ms": round3(p95),
            "maxMs": round3(max),
            "samples": gpu_samples,
        });
    }
    let pipe_frames = pipe_frames_after.saturating_sub(pipe_frames_before);
    let pipe = pipe_after.since(&pipe_before);
    let pipe_json = if pipe_frames == 0 {
        println!("    pipe/frame: counters unavailable (render thread not sampling)");
        json!({ "frames": 0, "available": false })
    } else {
        println!("    pipe/frame: {}", pipe.summary(pipe_frames));
        let frames = pipe_frames as f64;
        let per = |v: u64| ((v as f64 / frames) * 1000.0).round() / 1000.0;
        let mb = |v: u64| ((v as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        json!({
            "frames": pipe_frames,
            "available": true,
            "compose": { "width": pipe.compose_width, "height": pipe.compose_height },
            "passesPerFrame": {
                "compose": per(pipe.compose_passes),
                "filter": per(pipe.filter_passes),
                "nv12": per(pipe.nv12_passes),
                "sourceNv12": per(pipe.source_nv12_passes),
                "total": per(
                    pipe.compose_passes
                        + pipe.filter_passes
                        + pipe.nv12_passes
                        + pipe.source_nv12_passes,
                ),
            },
            "layerDrawsPerFrame": per(pipe.layer_draws),
            "composeDrawsPerFrame": per(pipe.compose_draws),
            "composeSkipsPerFrame": per(pipe.compose_skips),
            "ringPerFrame": {
                "published": per(pipe.ring_publishes),
                "gated": per(pipe.ring_gated),
            },
            "copiesPerFrame": {
                "canvas": per(pipe.canvas_copies),
                "slot": per(pipe.encoder_slot_copies),
                "repeat": per(pipe.repeat_copies),
            },
            "readbacksPerFrame": {
                "total": per(pipe.readbacks),
                "bgra": per(pipe.bgra_readbacks),
            },
            "vpBlitsPerFrame": per(pipe.video_processor_blits),
            "encodeSubmitsPerFrame": per(pipe.encode_submits),
            "sessions": pipe.encoder_sessions,
            "vramMB": {
                "total": mb(pipe.vram_bytes),
                "encoder": mb(pipe.vram_encoder_bytes),
                "nv12": mb(pipe.vram_nv12_bytes),
                "spare": mb(pipe.vram_spare_bytes),
                "canvas": mb(pipe.vram_canvas_bytes),
                "cache": mb(pipe.vram_cache_bytes),
            },
            "counters": {
                "composePasses": pipe.compose_passes,
                "composeDraws": pipe.compose_draws,
                "filterPasses": pipe.filter_passes,
                "nv12Passes": pipe.nv12_passes,
                "sourceNv12Passes": pipe.source_nv12_passes,
                "canvasCopies": pipe.canvas_copies,
                "slotCopies": pipe.encoder_slot_copies,
                "repeatCopies": pipe.repeat_copies,
                "readbacks": pipe.readbacks,
                "bgraReadbacks": pipe.bgra_readbacks,
                "vpBlits": pipe.video_processor_blits,
                "encodeSubmits": pipe.encode_submits,
            },
        })
    };
    // The encoder rows' own shape, printed next to the counters it has to explain: what `encode` and
    // `encode4k` put on the canvas, and what the compose size actually is (E2: today an in-process
    // encoder pins it to the base, so `encode4k` shows `compose 3840x2160`).
    let mut encode_json = Value::Null;
    if let Some(shape) = &encode_shape {
        println!(
            "    encode: {shape} | compose {}x{}, {} session(s), {} slot copy/frame, {} canvas copy/frame, {} vp blit/frame, work mean {wmean:.2} ms, vram encoder {:.1} MB / nv12 {:.1} MB",
            pipe.compose_width,
            pipe.compose_height,
            pipe.encoder_sessions,
            fmt_per(pipe.encoder_slot_copies, pipe_frames),
            fmt_per(pipe.canvas_copies, pipe_frames),
            fmt_per(pipe.video_processor_blits, pipe_frames),
            pipe.vram_encoder_bytes as f64 / (1024.0 * 1024.0),
            pipe.vram_nv12_bytes as f64 / (1024.0 * 1024.0),
        );
        encode_json = json!({
            "target": if encode4k && !encode4k_file { "stream" } else { "record" },
            "shape": shape,
            "sessions": pipe.encoder_sessions,
            "compose": { "width": pipe.compose_width, "height": pipe.compose_height },
            "slotCopiesPerFrame": fmt_per(pipe.encoder_slot_copies, pipe_frames),
            "canvasCopiesPerFrame": fmt_per(pipe.canvas_copies, pipe_frames),
            "vpBlitsPerFrame": fmt_per(pipe.video_processor_blits, pipe_frames),
            "vramMB": {
                "encoder": ((pipe.vram_encoder_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
                "nv12": ((pipe.vram_nv12_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
                "canvas": ((pipe.vram_canvas_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
                "cache": ((pipe.vram_cache_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            },
        });
    }
    let mut preview_json = Value::Null;
    if preview_row {
        let frames = pipe_frames.max(1) as f64;
        let per = |v: u64| (v as f64 / frames * 1000.0).round() / 1000.0;
        let preview_h = (u64::from(base_h) * u64::from(preview_width) / u64::from(base_w)) as u32;
        println!(
            "    preview: pane {preview_width}x{preview_h}, cap {} fps, ring={} | compose {}x{}, \
             compose passes {:.2}/frame ({:.2} draws, {:.2} layer draws), canvas copies {:.2}/frame, \
             read-backs {:.2}/frame (bgra {:.2}), preview targets created {}, canvas {:.2} MB (preview \
             target {:.2} MB), work mean {wmean:.2} ms \
             | `compose GPU` {:.3} ms is the main pass only; the preview pass has its own `preview \
             pass` line in the engine log's GPU per pass",
            if preview_cap_fps == 0 {
                "every frame".to_string()
            } else {
                preview_cap_fps.to_string()
            },
            preview_ring_lease.is_some(),
            pipe.compose_width,
            pipe.compose_height,
            per(pipe.compose_passes),
            per(pipe.compose_draws),
            per(pipe.layer_draws),
            per(pipe.canvas_copies),
            per(pipe.readbacks),
            per(pipe.bgra_readbacks),
            pipe.preview_targets_created,
            pipe.vram_canvas_bytes as f64 / (1024.0 * 1024.0),
            f64::from(preview_width) * f64::from(preview_h) * 4.0 / (1024.0 * 1024.0),
            st.gpu_ms.unwrap_or(0.0),
        );
        preview_json = json!({
            "paneWidth": preview_width,
            "paneHeight": preview_h,
            "capFps": preview_cap_fps,
            "ringForced": preview_ring_lease.is_some(),
            "compose": { "width": pipe.compose_width, "height": pipe.compose_height },
            "composePassesPerFrame": per(pipe.compose_passes),
            "composeDrawsPerFrame": per(pipe.compose_draws),
            "layerDrawsPerFrame": per(pipe.layer_draws),
            "canvasCopiesPerFrame": per(pipe.canvas_copies),
            "readbacksPerFrame": per(pipe.readbacks),
            "bgraReadbacksPerFrame": per(pipe.bgra_readbacks),
            "previewTargetsCreated": pipe.preview_targets_created,
            "canvasMB": ((pipe.vram_canvas_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            "previewTargetMB": ((f64::from(preview_width) * f64::from(preview_h) * 4.0
                / (1024.0 * 1024.0))
                * 100.0)
                .round()
                / 100.0,
            "mainPassGpuMs": st.gpu_ms.map(round3),
            "workMeanMs": round3(wmean),
        });
    }
    let mut studio_json = Value::Null;
    if studio {
        let preview = engine.shared_target(CanvasTarget::Preview);
        let ring_mb = |p: &ferrous_engine::SharedPreview| {
            3.0 * f64::from(p.width) * f64::from(p.height) * 4.0 / (1024.0 * 1024.0)
        };
        let ring_mb_value = preview.as_ref().map(ring_mb).unwrap_or(0.0);
        println!(
            "    studio: held={} preview_generation={:?} preview_serial={:?} preview={:?}x{:?} ({:.1} MB of ring) preview GPU {:?} ms",
            _studio_lease.is_some(),
            preview.as_ref().map(|p| p.generation),
            preview.as_ref().map(|p| p.serial),
            preview.as_ref().map(|p| p.width),
            preview.as_ref().map(|p| p.height),
            ring_mb_value,
            st.preview_gpu_ms,
        );
        studio_json = json!({
            "held": _studio_lease.is_some(),
            "previewGeneration": preview.as_ref().map(|p| p.generation),
            "previewSerial": preview.as_ref().map(|p| p.serial),
            "previewWidth": preview.as_ref().map(|p| p.width),
            "previewHeight": preview.as_ref().map(|p| p.height),
            "ringMB": round2(ring_mb_value),
            "previewGpuMs": st.preview_gpu_ms.map(round3),
        });
    }
    let mut ring_json = Value::Null;
    if ring {
        let published = engine.shared_target(CanvasTarget::Program);
        let ring_mb = |p: &ferrous_engine::SharedPreview| {
            3.0 * f64::from(p.width) * f64::from(p.height) * 4.0 / (1024.0 * 1024.0)
        };
        let ring_mb_value = published.as_ref().map(ring_mb).unwrap_or(0.0);
        let compose_per_frame = fmt_per(pipe.compose_passes, pipe_frames);
        let copies_per_frame = fmt_per(pipe.canvas_copies, pipe_frames);
        let draws_per_frame = fmt_per(pipe.compose_draws, pipe_frames);
        let skips_per_frame = fmt_per(pipe.compose_skips, pipe_frames);
        let publishes_per_frame = fmt_per(pipe.ring_publishes, pipe_frames);
        let gated_per_frame = fmt_per(pipe.ring_gated, pipe_frames);
        // The gate, stated as a number: the ring's own rate must be what the compositions follow.
        // At `ring_fps` = 60 on the 60 fps loop this is `light`'s 1.00; at half the rate it must be
        // ~0.50 (R1). `canvas copies` follows the *publications*, so it stays at the ring's rate in
        // both cases (R2 makes each one a copy instead of a full-canvas draw; it cannot change the
        // count).
        println!(
            "    ring: program target {ring_fps} fps requested, held={} generation={:?} serial={:?} \
             {:?}x{:?} ({ring_mb_value:.1} MB of ring) | compose {compose_per_frame:.2} passes/frame \
             ({draws_per_frame:.2} draws, {skips_per_frame:.2} skipped), canvas copies \
             {copies_per_frame:.2}/frame, ring {publishes_per_frame:.2} published / {gated_per_frame:.2} \
             gated per frame, work mean {wmean:.2} ms \
             (gate: compose ~= ring_fps/60; copies = the publication rate)",
            ring_lease.is_some(),
            published.as_ref().map(|p| p.generation),
            published.as_ref().map(|p| p.serial),
            published.as_ref().map(|p| p.width),
            published.as_ref().map(|p| p.height),
        );
        ring_json = json!({
            "target": "program",
            "fps": ring_fps,
            "held": ring_lease.is_some(),
            "generation": published.as_ref().map(|p| p.generation),
            "serial": published.as_ref().map(|p| p.serial),
            "width": published.as_ref().map(|p| p.width),
            "height": published.as_ref().map(|p| p.height),
            "ringMB": round2(ring_mb_value),
            "composePassesPerFrame": compose_per_frame,
            "composeDrawsPerFrame": draws_per_frame,
            "composeSkipsPerFrame": skips_per_frame,
            "canvasCopiesPerFrame": copies_per_frame,
            "ringPublishesPerFrame": publishes_per_frame,
            "ringGatedPerFrame": gated_per_frame,
        });
    }
    // R3's row: the luma wipe's mask uploads. The picture is the `light` layout plus one mix pass;
    // the mask is uploaded once per transition when its version changes, not once per frame.
    let mut luma_json = Value::Null;
    if luma_row {
        let frames = pipe_frames.max(1) as f64;
        let per = |v: u64| ((v as f64 / frames) * 1000.0).round() / 1000.0;
        let uploads = pipe.mask_uploads;
        println!(
            "    luma: luma wipe between two scenes at a 400 ms duration | mask uploads {uploads} over \
             {} frames ({:.3}/frame), compose {:.2} passes/frame ({:.2} draws), work mean {wmean:.2} ms \
             (one upload per transition: the map's version is unchanged for its whole length)",
            pipe_frames,
            per(uploads),
            per(pipe.compose_passes),
            per(pipe.compose_draws),
        );
        luma_json = json!({
            "maskUploads": uploads,
            "maskUploadsPerFrame": per(uploads),
            "composePassesPerFrame": per(pipe.compose_passes),
            "composeDrawsPerFrame": per(pipe.compose_draws),
        });
    }
    // R5's row: the static prefix rebuilt every frame. `prefix reallocations` is the number that must
    // stay at 1 (the first build); the cache MB is one canvas-sized texture either way.
    let mut prefix_json = Value::Null;
    if prefix_row {
        let mb = |v: u64| ((v as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        println!(
            "    prefix: {} builds, {} reallocations over {} frames | cache {:.1} MB | work mean {wmean:.2} ms \
             (a rebuild re-renders into the texture the last build used)",
            pipe.prefix_builds,
            pipe.prefix_reallocations,
            pipe_frames,
            mb(pipe.vram_cache_bytes),
        );
        prefix_json = json!({
            "builds": pipe.prefix_builds,
            "reallocations": pipe.prefix_reallocations,
            "frames": pipe_frames,
            "cacheMB": mb(pipe.vram_cache_bytes),
        });
    }
    // R8: process allocations over the measured window, per frame (it counts every thread; in a bench
    // the render thread is the only busy one). The number the audit's falsifier is checked against.
    let mut alloc_json = Value::Null;
    if counting {
        TRACING.store(false, Ordering::Relaxed);
        let (total, per_frame) = take_allocs(pipe_frames);
        let zeroed = ZERO_BYTES.swap(0, Ordering::Relaxed);
        let requested = ALLOC_BYTES.swap(0, Ordering::Relaxed);
        let lifetime = ALLOCS_TOTAL.load(Ordering::Relaxed);
        let cpu_ms = match (cpu_before, process_cpu_seconds()) {
            (Some(a), Some(b)) => Some((b - a) * 1000.0 / pipe_frames.max(1) as f64),
            _ => None,
        };
        println!(
            "    alloc: {total} process allocations over {pipe_frames} frames ({per_frame:.2}/frame) \
             | zeroed {:.2} MB/frame | requested {:.2} MB/frame | {lifetime} since process start{}",
            fmt_per(zeroed, pipe_frames) / (1024.0 * 1024.0),
            fmt_per(requested, pipe_frames) / (1024.0 * 1024.0),
            match cpu_ms {
                Some(ms) => format!(" | process cpu {ms:.3} ms/frame"),
                None => String::new(),
            }
        );
        let trace = if trace_every > 0 {
            dump_trace(pipe_frames)
        } else {
            Value::Null
        };
        alloc_json = json!({
            "total": total,
            "perFrame": round2(per_frame),
            "zeroedMBPerFrame": round3((fmt_per(zeroed, pipe_frames) / (1024.0 * 1024.0)) as f32),
            "requestedMBPerFrame": round3((fmt_per(requested, pipe_frames) / (1024.0 * 1024.0)) as f32),
            "cpuMsPerFrame": cpu_ms.map(|ms| round3(ms as f32)),
            "sinceProcessStart": lifetime,
            "trace": trace,
        });
    }
    let mut projector_json = Value::Null;
    if let Some(row) = projector {
        let preview = engine.shared_target(CanvasTarget::Preview);
        let target_exists = !row.multiview && projector_configured;
        let modeled = if row.multiview {
            usize::from(mv_requested && mv_lease.is_some())
        } else {
            usize::from(target_exists)
        };
        let unavailable = row.requested.saturating_sub(modeled);
        let ring_mb = if row.multiview {
            ring_vram_mb([engine.shared_multiview_sheet()])
        } else if preview.is_some() {
            ring_vram_mb([preview.clone()])
        } else {
            0.0
        };
        let target_text = if row.multiview {
            match (mv_sheet, mv_lease.as_ref()) {
                (Some((w, h)), Some(p)) => format!(
                    "tile sheet {w}x{h} consumers={} generation={} serial={}",
                    p.consumers, p.generation, p.serial
                ),
                (Some((w, h)), None) => format!("tile sheet {w}x{h} not published"),
                (None, _) => "tile sheet size unavailable".to_string(),
            }
        } else if let Some(p) = preview.as_ref() {
            format!(
                "{}x{} consumers={} generation={} serial={}",
                p.width, p.height, p.consumers, p.generation, p.serial
            )
        } else {
            "not published".to_string()
        };
        let mut gpu_stats = Value::Null;
        let gpu_text = if projector_gpu_samples.is_empty() {
            "none (no side compose sampled)".to_string()
        } else {
            let mut v = projector_gpu_samples.clone();
            let m = mean(&v);
            let p95 = pct(&mut v, 0.95);
            let max = v.last().copied().unwrap_or(0.0);
            gpu_stats = json!({
                "meanMs": round3(m),
                "p95Ms": round3(p95),
                "maxMs": round3(max),
                "composes": projector_gpu_samples.len(),
            });
            format!(
                "mean {m:.3} p95 {p95:.3} max {max:.3} ms over {} composes",
                projector_gpu_samples.len()
            )
        };
        println!(
            "    projectors: requested={} modeled={modeled} unavailable={unavailable} idle={} held={} prewarm={} | {} {target_text} | ring vram {ring_mb:.1} MB | preview compose GPU {gpu_text}",
            row.requested,
            row.idle,
            projector_lease.is_some(),
            projector_prewarm,
            if row.multiview {
                "grid target"
            } else {
                "preview target"
            },
        );
        projector_json = json!({
            "requested": row.requested,
            "modeled": modeled,
            "unavailable": unavailable,
            "idle": row.idle,
            "multiview": row.multiview,
            "held": projector_lease.is_some(),
            "prewarm": projector_prewarm,
            "target": target_text,
            "ringMB": round2(ring_mb),
            "previewComposeGpuMs": gpu_stats,
        });
        if unavailable > 0 {
            let reason = if row.multiview {
                "the tile sheet did not publish (no ring support, or the grid was withdrawn)"
            } else if row.idle {
                "the projector config API is not in this build; the idle row requests no ring, so it must equal light"
            } else {
                "the scene:{name} projector target is not in this build (only program and preview exist)"
            };
            println!(
                "    projectors-unavailable: {unavailable} of {} ({reason})",
                row.requested
            );
        }
    }
    // Multiview tier (b): the row the GPU-budget rule is checked with — compose passes/frame, the
    // per-tile compose GPU, read-backs, the preview's own GPU time and the programme compose width.
    let mut multiview_json = Value::Null;
    if mv {
        let status = engine.multiview_status();
        let sheet = engine.shared_multiview_sheet();
        let frames = pipe_frames.max(1) as f64;
        let per = |v: u64| (v as f64 / frames * 1000.0).round() / 1000.0;
        let (compose_passes, readbacks, bgra) = (
            per(pipe.compose_passes),
            per(pipe.readbacks),
            per(pipe.bgra_readbacks),
        );
        let mut gpu_stats = Value::Null;
        let gpu_text = if mv_gpu_samples.is_empty() {
            "none (no sheet compose sampled)".to_string()
        } else {
            let mut v = mv_gpu_samples.clone();
            let m = mean(&v);
            let p95 = pct(&mut v, 0.95);
            let max = v.last().copied().unwrap_or(0.0);
            let per_tile = if status.drawn_tiles > 0 {
                m / status.drawn_tiles as f32
            } else {
                0.0
            };
            gpu_stats = json!({
                "meanMs": round3(m),
                "p95Ms": round3(p95),
                "maxMs": round3(max),
                "perTileMs": round3(per_tile),
                "composes": mv_gpu_samples.len(),
            });
            format!(
                "mean {m:.3} p95 {p95:.3} max {max:.3} ms over {} sheets ({} cells each, {per_tile:.4} ms/tile)",
                mv_gpu_samples.len(),
                status.drawn_tiles
            )
        };
        let program_compose_gpu = {
            let v: Vec<f32> = ft.iter().filter_map(|f| f.gpu_ms).collect();
            if v.is_empty() {
                "none".to_string()
            } else {
                format!("mean {:.3} ms", mean(&v))
            }
        };
        println!(
            "    multiview: requested={} held={} sheet={} tiles={} columns={} tile={}x{} fps=30 | compose passes/frame {compose_passes:.3} read-backs/frame {readbacks:.3} (bgra {bgra:.3}) | sheet compose GPU {gpu_text} | preview target GPU {} | program compose width {}x{} | compose GPU {program_compose_gpu} | served {} of {} tiles, {} composes{}",
            mv_requested,
            mv_lease.is_some(),
            mv_sheet
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| "none".to_string()),
            mv_tiles,
            mv_columns,
            mv_sheet.map_or(0, |s| s.0 / mv_columns.max(1)),
            mv_sheet.map_or(0, |s| s.1 / mv_rows.max(1)),
            st.preview_gpu_ms
                .map(|ms| format!("{ms:.3} ms"))
                .unwrap_or_else(|| "none (this row uses no preview target)".to_string()),
            pipe.compose_width,
            pipe.compose_height,
            status.served_tiles,
            status.requested_tiles,
            status.composes,
            status
                .reason
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default(),
        );
        multiview_json = json!({
            "requested": mv_requested,
            "off": mv_off,
            "held": mv_lease.is_some(),
            "sheet": mv_sheet.map(|(w, h)| json!({ "width": w, "height": h })),
            "tiles": mv_tiles,
            "columns": mv_columns,
            "rows": mv_rows,
            "tileWidth": mv_sheet.map_or(0, |s| s.0 / mv_columns.max(1)),
            "tileHeight": mv_sheet.map_or(0, |s| s.1 / mv_rows.max(1)),
            "servedTiles": status.served_tiles,
            "requestedTiles": status.requested_tiles,
            "drawnTiles": status.drawn_tiles,
            "composes": status.composes,
            "generation": sheet.as_ref().map(|p| p.generation),
            "serial": sheet.as_ref().map(|p| p.serial),
            "target": sheet.as_ref().map(|p| json!({
                "width": p.width,
                "height": p.height,
                "consumers": p.consumers,
            })),
            "ringMB": round2(ring_vram_mb([sheet.clone()])),
            "passesPerFrame": { "compose": round3(compose_passes as f32) },
            "readbacksPerFrame": {
                "total": round3(readbacks as f32),
                "bgra": round3(bgra as f32),
            },
            "sheetComposeGpuMs": gpu_stats,
            "previewGpuMs": st.preview_gpu_ms.map(round3),
            "programComposeWidth": pipe.compose_width,
            "programComposeHeight": pipe.compose_height,
            "reason": status.reason,
        });
    }
    let mut ab_json = Value::Null;
    if ab {
        // The row the decision table quotes: the same counters the `studio` row reports, for the
        // one-item shape, plus the state the pane was in (side, held, whether the picture is the
        // requested chain's result) and the program's compose width — the `any_shared_wanted` clause
        // of FILTERS-AB §6.7 has to be visible here, not assumed.
        let preview = engine.shared_target(CanvasTarget::Preview);
        let status = engine.filter_preview_status();
        let ring_mb_value = ring_vram_mb([preview.clone()]);
        let frames = pipe_frames.max(1) as f64;
        let per = |v: u64| (v as f64 / frames * 1000.0).round() / 1000.0;
        let (compose_passes, filter_passes) = (per(pipe.compose_passes), per(pipe.filter_passes));
        let (readbacks, bgra) = (per(pipe.readbacks), per(pipe.bgra_readbacks));
        let mut gpu_stats = Value::Null;
        let gpu_text = if ab_gpu_samples.is_empty() {
            "none (no side compose sampled)".to_string()
        } else {
            let mut v = ab_gpu_samples.clone();
            let m = mean(&v);
            let p95 = pct(&mut v, 0.95);
            let max = v.last().copied().unwrap_or(0.0);
            gpu_stats = json!({
                "meanMs": round3(m),
                "p95Ms": round3(p95),
                "maxMs": round3(max),
                "composes": ab_gpu_samples.len(),
            });
            format!(
                "mean {m:.3} p95 {p95:.3} max {max:.3} ms over {} composes",
                ab_gpu_samples.len()
            )
        };
        let program_compose_gpu = {
            let v: Vec<f32> = ft.iter().filter_map(|f| f.gpu_ms).collect();
            if v.is_empty() {
                "none".to_string()
            } else {
                format!("mean {:.3} ms", mean(&v))
            }
        };
        let side_text = match (ab_side, status.side) {
            (None, _) => "off".to_string(),
            (Some(_), FilterPreviewSide::Original) => "A (original)".to_string(),
            (Some(_), FilterPreviewSide::Filtered) => "B (filtered)".to_string(),
        };
        println!(
            "    filters-ab: side {side_text} requested={} held={} item={} serial={} stale={}{} | preview target {} | ring vram {ring_mb_value:.1} MB | compose passes/frame {compose_passes:.3} filter passes/frame {filter_passes:.3} read-backs/frame {readbacks:.3} (bgra {bgra:.3}) | preview compose GPU {gpu_text} | program compose width {}x{} | compose GPU {program_compose_gpu}",
            ab_side.is_some(),
            ab_lease.is_some(),
            status.item_id,
            status.serial,
            status.stale,
            status
                .reason
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default(),
            preview.as_ref().map_or_else(
                || "not published".to_string(),
                |p| format!(
                    "{}x{} consumers={} generation={} serial={}",
                    p.width, p.height, p.consumers, p.generation, p.serial
                )
            ),
            pipe.compose_width,
            pipe.compose_height,
        );
        ab_json = json!({
            "side": ab_side.map(|s| match s {
                FilterPreviewSide::Original => "original",
                FilterPreviewSide::Filtered => "filtered",
            }),
            "requested": ab_side.is_some(),
            "held": ab_lease.is_some(),
            "item": status.item_id,
            "serial": status.serial,
            "active": status.active,
            "stale": status.stale,
            "reason": status.reason,
            "target": preview.as_ref().map(|p| json!({
                "width": p.width,
                "height": p.height,
                "consumers": p.consumers,
                "generation": p.generation,
                "serial": p.serial,
            })),
            "ringMB": round2(ring_mb_value),
            "passesPerFrame": {
                "compose": round3(compose_passes as f32),
                "filter": round3(filter_passes as f32),
            },
            "readbacksPerFrame": {
                "total": round3(readbacks as f32),
                "bgra": round3(bgra as f32),
            },
            "previewComposeGpuMs": gpu_stats,
            "programComposeWidth": pipe.compose_width,
        });
    }
    if let Some(path) = args.json.clone() {
        let unix_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let doc = json!({
            "schema": "ferrous.render-bench",
            "version": 1,
            "unixTime": unix_time,
            "scene": scene,
            "renderer": st.renderer,
            "gpu": gpu,
            // A row that fell back to the CPU compositor (or was rebuilt) is not a GPU row: the
            // pass counters still exist but they are the CPU path's. Read this before quoting.
            "gpuResets": st.gpu_resets,
            "gpuCpuFallback": st.gpu_cpu_fallback,
            "warmupSec": warmup_secs,
            "measureSec": secs,
            "frames": n,
            "frame": {
                "intervalMs": {
                    "mean": round3(imean),
                    "sd": round3(isd),
                    "p99": round3(frame_p99),
                    "max": round3(frame_max),
                    "over25ms": late,
                },
                "workMs": {
                    "mean": round3(wmean),
                    "p95": round3(work_p95),
                    "p99": round3(work_p99),
                    "max": round3(work_max),
                },
                "lagged": lagged,
            },
            "stagesMs": Value::Object(stages_json),
            "composeGpuMs": gpu_json,
            "pipe": pipe_json,
            "studio": studio_json,
            "preview": preview_json,
            "encode": encode_json,
            "ring": ring_json,
            "luma": luma_json,
            "prefix": prefix_json,
            "alloc": alloc_json,
            "projector": projector_json,
            "multiview": multiview_json,
            "filtersAb": ab_json,
        });
        match serde_json::to_string_pretty(&doc) {
            Ok(text) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                if let Err(e) = std::fs::write(&path, text + "\n") {
                    eprintln!("render_bench: could not write {}: {e}", path.display());
                }
            }
            Err(e) => eprintln!("render_bench: could not serialise the JSON result: {e}"),
        }
    }
    if let Some(dir) = record_dir {
        engine.stop_recording();
        // Let FFmpeg finalise before removing the scratch folder.
        std::thread::sleep(Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(dir);
    }
    if _stream.is_some() {
        // `encode4k`: close the stream's FFmpeg deterministically (the UDP receiver is local, so the
        // finalise is immediate) instead of leaving it to `Engine::drop`.
        engine.stop_streaming();
        std::thread::sleep(Duration::from_millis(300));
    }
}
