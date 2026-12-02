//! Steady-frame cost of the whole engine at 1080p, 1440p and 4K, per feature combination
//! (ignored: needs a real GPU, FFmpeg and a few minutes).
//!
//! ```text
//! cargo test -p ferrous-engine --release --test gpu_frame_cost -- \
//!     --ignored --nocapture --test-threads=1
//! ```
//!
//! Read-only: nothing here changes production code. Each phase starts/stops real outputs and reads
//! the engine's own instrumentation (`frame_times`, `status`, `nv12_stats`), so what is printed is
//! the render thread's measured work, not an estimate.
//!
//! Per phase it prints:
//! - `interval` median ms between frames (60 fps = 16.67);
//! - `work` median / p95 ms the render thread spent;
//! - `gpu` the main composite pass (hardware timestamps);
//! - `wait` ms the render thread blocked on the GPU read-back;
//! - `stages` the six loop stages (collected because `FERROUS_PERF_LOG=1`);
//! - `paths` NV12 conversions and BGRA read-backs per 100 frames, which says whether the frame took
//!   the zero-copy NV12 path or the BGRA one.

#![allow(clippy::field_reassign_with_default)]
use std::collections::HashMap;
use std::time::Duration;

use ferrous_core::{
    LinkCodec, LinkOutputSettings, LinkSourceTarget, RendererMode, SceneCollection, Settings,
    SourceConfig, TextAlign, Transform, VideoSettings,
};
use ferrous_engine::{Engine, PreviewConfig, FRAME_STAGES};

const WARMUP: Duration = Duration::from_millis(1500);
const MEASURE: Duration = Duration::from_millis(3000);

fn canvas_scene(canvas: (u32, u32)) -> (SceneCollection, u64) {
    // Ten layers: a static full-canvas colour (a decoded capture stand-in), an animated
    // 640x360 test pattern (webcam stand-in) that also keeps the memo from skipping the frame,
    // four text labels and four colour blocks.
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let mut add = |name: &str, cfg: SourceConfig| scenes.add_item(name, cfg);

    add(
        "Background",
        SourceConfig::Color {
            bgra: [24, 24, 32, 255],
            width: canvas.0,
            height: canvas.1,
        },
    );
    let cam = add(
        "Cam",
        SourceConfig::TestPattern {
            width: 640,
            height: 360,
        },
    );
    for i in 0..4u32 {
        add(
            "Label",
            SourceConfig::Text {
                text: format!("Layer {i}"),
                from_file: None,
                font: String::new(),
                size: 32.0,
                bgra: [255, 255, 255, 255],
                outline: ([0, 0, 0, 255], 2),
                background: [0, 0, 0, 0],
                align: TextAlign::Left,
                wrap_width: 0,
            },
        );
    }
    for i in 0..4u32 {
        add(
            "Block",
            SourceConfig::Color {
                bgra: [40 + i as u8 * 30, 90, 160, 255],
                width: 160,
                height: 90,
            },
        );
    }
    if let Some(item) = scenes
        .current_scene_mut()
        .items
        .iter_mut()
        .find(|i| i.id == cam)
    {
        item.transform = Transform {
            x: 40.0,
            y: 40.0,
            scale_x: 0.8,
            scale_y: 0.8,
            ..Default::default()
        };
    }
    (scenes, cam)
}

fn capture_scene(canvas: (u32, u32)) -> SceneCollection {
    // A single full-canvas test pattern: its sweep moves every frame, so it re-uploads the whole
    // canvas to the GPU every frame. That is the worst case a CPU-side capture can do (a real
    // WGC/game capture keeps the picture on the GPU); it is here to price the upload.
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Capture",
        SourceConfig::TestPattern {
            width: canvas.0,
            height: canvas.1,
        },
    );
    scenes
}

fn settings_for(canvas: (u32, u32), links: Vec<LinkOutputSettings>) -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: canvas.0,
        base_height: canvas.1,
        output_width: canvas.0,
        output_height: canvas.1,
        fps: 60,
        renderer: RendererMode::Auto,
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: true,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    // The encoder the user would pick: the GPU path (zero-copy NVENC) by default, or a CPU encoder
    // to price the BGRA/FFmpeg path (`FERROUS_COST_ENCODER=libx264`).
    let encoder = std::env::var("FERROUS_COST_ENCODER").unwrap_or_else(|_| "h264_nvenc".into());
    // NVENC takes p1-p7, libx264/x265 take named presets; the wrong one makes FFmpeg exit at once.
    let preset = if encoder.contains("nvenc") {
        "p5"
    } else {
        "veryfast"
    };
    settings.record.encoder.encoder = encoder.clone();
    settings.record.encoder.preset = preset.into();
    settings.stream.encoder.encoder = encoder;
    settings.stream.encoder.preset = preset.into();
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = std::env::temp_dir().join("ferrous-gpu-cost");
    let _ = std::fs::create_dir_all(&settings.record.folder);
    settings.links = links;
    settings
}

fn link(canvas: (u32, u32)) -> LinkOutputSettings {
    LinkOutputSettings {
        enabled: true,
        name: "cost".into(),
        target: LinkSourceTarget::Program,
        codec: LinkCodec::Jpeg {
            quality: 85,
            full_chroma: false,
        },
        width: canvas.0,
        height: canvas.1,
        fps: 0,
        port: 0,
        pin: String::new(),
        audio: false,
        ..Default::default()
    }
}

fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

fn p95(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() as f32 * 0.95) as usize).min(v.len() - 1)]
}

fn preview(on: bool) -> PreviewConfig {
    PreviewConfig {
        enabled: on,
        main: on,
        vertical: false,
        max_fps: 0,
        width: 1280,
        vertical_width: 720,
    }
}

fn start_recording(engine: &Engine) {
    if let Err(e) = engine.start_recording() {
        println!("note\trecording not started: {e}");
    }
}

fn start_stream(engine: &Engine) {
    // A live (small-queue, real-time) FLV output written to a local file: everything a stream does
    // except the network.
    let path = std::env::temp_dir()
        .join("ferrous-gpu-cost")
        .join("stream.flv");
    let _ = std::fs::remove_file(&path);
    let url = path.to_string_lossy().replace('\\', "/");
    if let Err(e) = engine.start_streaming_as(&HashMap::new(), Some((url, String::new()))) {
        println!("note\tstream not started: {e}");
    }
}

/// Measures one phase: `arm` runs first (start outputs / connect a receiver), then 1.5 s warm-up,
/// then 3 s sampled.
fn measure_phase(
    label: &str,
    engine: &Engine,
    name: &str,
    arm: impl FnOnce(&Engine),
    disarm: impl FnOnce(&Engine),
) {
    arm(engine);
    std::thread::sleep(WARMUP);
    let before = engine.nv12_stats();
    std::thread::sleep(MEASURE);
    // Only the frames this phase produced: the ring holds up to 600 (10 s) and older phases may
    // still be in it, so keep the tail of the 3 s measurement window.
    let all = engine.frame_times();
    let start = all.len().saturating_sub(150);
    let samples = &all[start..];
    let after = engine.nv12_stats();
    let st = engine.status();
    // The counters cover the whole 3 s window (more frames than the ring keeps), so the rate is
    // per frame at the measured rate rather than per print sample.
    let window_frames = (st.fps * MEASURE.as_secs_f32()).max(1.0) as f64;
    let per100 = |now: u64, was: u64| (now.saturating_sub(was)) as f64 * 100.0 / window_frames;
    println!(
        "frame\t{label}\t{name}\tframes={}\tinterval_median_ms={:.2}\twork_median_ms={:.2}\twork_p95_ms={:.2}\tgpu_pass_ms={:.3}\tgpu_wait_ms={:.3}\tlagged={}\tcanvas_per_100={:.0}\tscaled_per_100={:.0}\tbgra_per_100={:.0}\tfps={:.1}",
        samples.len(),
        median(samples.iter().map(|s| s.interval_ms).collect()),
        median(samples.iter().map(|s| s.work_ms).collect()),
        p95(samples.iter().map(|s| s.work_ms).collect()),
        st.gpu_ms.unwrap_or(f32::NAN),
        st.gpu_wait_ms,
        st.lagged_frames,
        per100(after.canvas_frames, before.canvas_frames),
        per100(after.scaled_frames, before.scaled_frames),
        per100(after.bgra_readbacks, before.bgra_readbacks),
        st.fps,
    );
    for (i, stage) in FRAME_STAGES.iter().enumerate() {
        println!(
            "stage\t{label}\t{name}\t{stage}\tmedian_ms={:.2}",
            median(samples.iter().map(|s| s.stages_ms[i]).collect()),
        );
    }
    disarm(engine);
    std::thread::sleep(Duration::from_millis(400));
}

#[test]
#[ignore]
fn steady_frame_cost_by_resolution() {
    // The render loop only keeps `frame_times` (and turns GPU timestamp queries on) when this is
    // set; it is read when the loop starts, so it must be set before `Engine::start`.
    std::env::set_var("FERROUS_PERF_LOG", "1");
    let ffmpeg = ferrous_encode::ffmpeg::locate("");
    println!(
        "startup\tffmpeg={}\tencoder={}",
        ffmpeg.display(),
        std::env::var("FERROUS_COST_ENCODER").unwrap_or_else(|_| "h264_nvenc".into()),
    );

    for canvas in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let label = format!("{}x{}", canvas.0, canvas.1);
        let (scenes, cam_id) = canvas_scene(canvas);
        let engine = Engine::start(settings_for(canvas, vec![link(canvas)]), scenes);
        std::thread::sleep(Duration::from_secs(2));
        println!("startup\t{label}\trenderer={}", engine.status().renderer);

        measure_phase(
            &label,
            &engine,
            "idle (no preview, no outputs)",
            |e| e.set_preview_config(preview(false)),
            |_| {},
        );
        measure_phase(
            &label,
            &engine,
            "10 layers + preview",
            |e| e.set_preview_config(preview(true)),
            |_| {},
        );
        measure_phase(
            &label,
            &engine,
            "record only (no preview)",
            |e| {
                e.set_preview_config(preview(false));
                start_recording(e);
            },
            |e| e.stop_recording(),
        );
        measure_phase(
            &label,
            &engine,
            "preview + record",
            |e| {
                e.set_preview_config(preview(true));
                start_recording(e);
            },
            |e| e.stop_recording(),
        );
        measure_phase(
            &label,
            &engine,
            "preview + record + stream",
            |e| {
                start_recording(e);
                start_stream(e);
            },
            |e| {
                e.stop_streaming();
                e.stop_recording();
            },
        );
        measure_phase(
            &label,
            &engine,
            "preview + record + stream + multiview",
            |e| {
                start_recording(e);
                start_stream(e);
                e.set_multiview(true);
            },
            |e| {
                e.set_multiview(false);
                e.stop_streaming();
                e.stop_recording();
            },
        );
        measure_phase(
            &label,
            &engine,
            "preview + record + stream + projector",
            |e| {
                start_recording(e);
                start_stream(e);
                e.watch_source(Some(cam_id));
            },
            |e| {
                e.watch_source(None);
                e.stop_streaming();
                e.stop_recording();
            },
        );

        // The Link, measured with a real receiver attached on loopback (a Link with no client is
        // free, so it only costs anything here).
        let port = engine.link_stats().first().map(|l| l.1).unwrap_or(0);
        if port != 0 {
            let rx = ferrous_link::LinkReceiver::start(
                &format!("127.0.0.1:{port}"),
                "",
                ferrous_encode::ffmpeg::locate(""),
                None,
            );
            std::thread::sleep(Duration::from_secs(2));
            measure_phase(
                &label,
                &engine,
                "preview + Link (receiver on loopback)",
                |_| {},
                |_| {},
            );
            drop(rx);
            std::thread::sleep(Duration::from_millis(500));
        } else {
            println!("note\t{label}: the Link has no port yet");
        }

        // Worst case for a CPU-side source: a full-canvas picture re-uploaded every frame.
        engine.set_scenes(&capture_scene(canvas));
        std::thread::sleep(Duration::from_millis(500));
        measure_phase(
            &label,
            &engine,
            "preview + full-canvas CPU capture (upload every frame)",
            |e| e.set_preview_config(preview(true)),
            |_| {},
        );
        engine.set_preview_config(preview(false));
        drop(engine);
        std::thread::sleep(Duration::from_secs(1));
    }
}
