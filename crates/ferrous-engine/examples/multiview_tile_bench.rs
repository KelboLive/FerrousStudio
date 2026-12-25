//! What a **live** multiview grid costs the engine, measured without changing the engine.
//!
//! `cargo run --release -p ferrous-engine --example multiview_tile_bench -- [secs] [cpu|gpu] [off|tile]`
//!
//! This is the engine half of tier (a) in `docs/archive/wip/perf/MULTIVIEW-DESIGN.md`: one picture of the
//! programme scene at tile size, per due frame, on top of the normal program composition. The
//! engine has no grid pass yet (the design says why), but it already has exactly that shape: the
//! preview pass. `PreviewConfig { width: 320, max_fps: 30 }` draws the composed canvas into a
//! 320x180 RGBA texture and reads it back — the same `PreviewPass` a tile pass would be a second
//! instance of (`ferrous-render/src/gpu.rs`, `PreviewPass`). So this bench measures the real cost
//! of the pass and the read-back, on a real 1080p program composition, with no renderer change.
//!
//! `off` and `tile` run the same scene and the same program composition; the only difference is
//! the tile-sized pass. Both **request the program shared ring without taking a lease**, which is
//! what pins the program composition at the base size: with no ring request and no output, P0-6
//! would compose at the preview width, and `tile` would then be *cheaper* than `off` for the wrong
//! reason (`compose_size`, `crates/ferrous-engine/src/lib.rs`). Requesting the ring without
//! acquiring it stages no fence wait, so nothing stalls the GPU.
//!
//! The default tile is **480 px wide**: on a 1920x1080 composition that is the largest picture the
//! preview pass averages honestly (it caps at 4x4 taps, so 4:1 is its limit; a 320-wide picture of
//! a 1080p canvas is 6:1 and would alias even though it costs less). `FERROUS_MV_TILE_W` changes
//! it if a different size is being considered.
//!
//! Rows, per mode:
//!
//! - frame interval and render-loop work (mean / p95 / max), the `render_bench` shape;
//! - per-stage means, including `previews` (where the tile pass and its map land);
//! - `compose GPU` — the program pass's own timestamp;
//! - `pipe/frame` — the standard counters: compose passes, read-backs (total and BGRA), copies.
//!
//! The delta between `off` and `tile` is what tier (a) adds. The falsifier in the design: compose
//! passes must not move (a tile pass is not a composition), read-backs rise by ~`tile_fps / 60` per
//! frame, and `compose GPU` must stay inside its noise. If the *program* pass changes, something
//! asked for the base-size composition that `off` did not.
//!
//! The sheet arithmetic (one compose at tile size vs. one sheet pass, copies, read-back bytes,
//! ring VRAM) is `cargo run -p ferrous-multiview --example sheet`, which needs no engine and no GPU.

#![allow(clippy::field_reassign_with_default)]
use std::time::{Duration, Instant};

use ferrous_core::{
    RendererMode, SceneCollection, Settings, SourceConfig, TextAlign, Transform, VideoSettings,
};
use ferrous_engine::{
    CanvasTarget, Engine, PreviewConfig, SharedPreviewConfig, SharedPreviewFormat, FRAME_STAGES,
};

fn pct(v: &mut [f32], p: f32) -> f32 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f32 * p) as usize]
}

fn usage() -> ! {
    eprintln!(
        "usage: multiview_tile_bench [secs] [cpu|gpu] [off|tile]\n\
         \x20       secs  measured seconds after a 3 s warm-up (default 10)\n\
         \x20       cpu|gpu  renderer (default gpu)\n\
         \x20       off|tile  no tile pass (default) or a 480-wide one at 30 fps\n\
         \x20       FERROUS_MV_TILE_W (default 480) and FERROUS_MV_TILE_FPS (default 30) tune the tile"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
    }
    let secs: u64 = args
        .first()
        .map(|s| s.parse().unwrap_or_else(|_| usage()))
        .unwrap_or(10);
    let gpu = args.get(1).map(String::as_str).unwrap_or("gpu") == "gpu";
    let tile_on = match args.get(2).map(String::as_str).unwrap_or("off") {
        "off" => false,
        "tile" => true,
        other => {
            eprintln!("multiview_tile_bench: unknown mode '{other}'");
            usage()
        }
    };
    let tile_w: u32 = std::env::var("FERROUS_MV_TILE_W")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| *v >= 16)
        .unwrap_or(480);
    let tile_fps: u32 = std::env::var("FERROUS_MV_TILE_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &u32| *v > 0)
        .unwrap_or(30);

    // The compose pass's own timestamp is printed, so this run is a stats consumer (P1-4's gate is
    // off by default and the engine reads this once at startup).
    if gpu && std::env::var_os("FERROUS_GPU_STATS").is_none() {
        std::env::set_var("FERROUS_GPU_STATS", "1");
    }

    let (base_w, base_h) = (1920u32, 1080u32);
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
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;

    // The `light` layout: a moving full-canvas source (a stand-in for game capture), a scaled
    // overlay and a text layer. Nothing is pushed from this thread, so both modes see the same
    // source work and the only variable is the tile pass.
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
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
            text: "Ferrous multiview tile bench".into(),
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

    let engine = Engine::start(settings, scenes);
    // Pin the program composition at the base size in **both** modes: a requested (not held) ring
    // joins `force_base` (`compose_size`). No lease is taken, so no slot is ever held and no fence
    // wait is staged.
    engine.set_shared_target(
        CanvasTarget::Program,
        Some(SharedPreviewConfig {
            width: 0,
            height: 0,
            format: SharedPreviewFormat::Bgra8,
            max_fps: 0,
            consumers: 1,
        }),
    );
    let wait = Instant::now();
    while wait.elapsed() < Duration::from_secs(10)
        && engine.shared_target(CanvasTarget::Program).is_none()
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ring = engine.shared_target(CanvasTarget::Program);
    if ring.is_none() {
        eprintln!(
            "multiview tile bench: the program ring did not publish ({}); the program composition \
             is not pinned to the base size, so compare `off` and `tile` with care",
            engine.status().renderer
        );
    }
    engine.set_preview_config(if tile_on {
        PreviewConfig {
            enabled: true,
            main: true,
            vertical: false,
            max_fps: tile_fps,
            width: tile_w,
            vertical_width: 720,
        }
    } else {
        PreviewConfig {
            enabled: false,
            main: false,
            vertical: false,
            max_fps: 0,
            width: 1280,
            vertical_width: 720,
        }
    });
    if tile_on {
        // The CPU preview frame is what proves the pass ran (and is the read-back cost when the
        // shell cannot take a texture); wait for the first one so the run does not measure startup.
        let wait = Instant::now();
        while wait.elapsed() < Duration::from_secs(10) && engine.preview().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    std::thread::sleep(Duration::from_secs(3));
    let (pipe_before, pipe_frames_before) = engine.pipeline_counters();
    let lag0 = engine.status().lagged_frames;
    std::thread::sleep(Duration::from_secs(secs));
    let st = engine.status();
    let (pipe_after, pipe_frames_after) = engine.pipeline_counters();
    let ft = engine.frame_times();
    if ft.len() < 10 {
        eprintln!(
            "multiview tile bench: the render loop produced {} frame sample(s); nothing to report \
             (is the engine running on this machine?)",
            ft.len()
        );
        return;
    }
    let n = (secs as usize * 60).min(ft.len());
    let ft = &ft[ft.len() - n..];
    let iv: Vec<f32> = ft.iter().map(|f| f.interval_ms).collect();
    let wk: Vec<f32> = ft.iter().map(|f| f.work_ms).collect();
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let (imean, wmean) = (mean(&iv), mean(&wk));
    let work_p95 = pct(&mut wk.clone(), 0.95);
    let mut sorted_work = wk.clone();
    sorted_work.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let work_max = sorted_work.last().copied().unwrap_or(0.0);
    let lagged = st.lagged_frames - lag0;

    println!(
        "{} {:<4} | {} | frame interval {imean:.2} ms | work mean {wmean:.2} p95 {work_p95:.2} \
         max {work_max:.2} ms | lagged {lagged}",
        if gpu { "GPU" } else { "CPU" },
        if tile_on { "tile" } else { "off" },
        st.renderer,
    );
    if tile_on {
        println!(
            "    tile: {tile_w} px wide at {tile_fps} fps (one preview pass + RGBA read-back){}",
            ring.as_ref()
                .map(|r| format!(" | program ring {}x{}", r.width, r.height))
                .unwrap_or_default()
        );
    }
    for (i, name) in FRAME_STAGES.iter().enumerate() {
        let m = mean(&ft.iter().map(|f| f.stages_ms[i]).collect::<Vec<_>>());
        println!("    {name:<18} mean {m:6.2} ms");
    }
    let mut gpu_ms: Vec<f32> = ft.iter().filter_map(|f| f.gpu_ms).collect();
    if !gpu_ms.is_empty() {
        let m = mean(&gpu_ms);
        let p95 = pct(&mut gpu_ms, 0.95);
        println!("    {:<18} mean {m:6.3} ms  p95 {p95:6.3}", "compose GPU");
    } else {
        println!("    compose GPU        not measured (CPU renderer or no timestamp support)");
    }
    let pipe_frames = pipe_frames_after.saturating_sub(pipe_frames_before);
    if pipe_frames == 0 {
        println!("    pipe/frame: counters unavailable (render thread not sampling)");
    } else {
        let pipe = pipe_after.since(&pipe_before);
        let per = |v: u64| v as f64 / pipe_frames as f64;
        println!(
            "    pipe/frame: compose {:.2} passes, read-backs {:.2} (bgra {:.2}), canvas copies {:.2}, \
             layer draws {:.2}, frame {}x{}",
            per(pipe.compose_passes),
            per(pipe.readbacks),
            per(pipe.bgra_readbacks),
            per(pipe.canvas_copies),
            per(pipe.layer_draws),
            pipe.compose_width,
            pipe.compose_height,
        );
        println!("    pipe/frame (full): {}", pipe.summary(pipe_frames));
    }
    println!(
        "    preview serial: {:?} | gpu wait {:.2} ms | gpu stalls {}",
        engine.preview().map(|p| (p.width, p.height, p.serial)),
        st.gpu_wait_ms,
        st.gpu_stalls,
    );
}
