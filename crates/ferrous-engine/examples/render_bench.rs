//! Render-loop frame pacing and per-stage cost under a realistic load.
//! `cargo run --release -p ferrous-engine --example render_bench -- [secs] [cpu|gpu] [light|heavy|4k]`
//!
//! light: 1080p60 canvas, a moving full-screen source (stand-in for game
//!        capture), a scaled overlay, text, preview on.
//! heavy: light + 1080x1920 vertical canvas + an Ferrous Link JPEG output
//!        with a receiver attached (shares the CPU, like a real setup).
//! 4k:    3840x2160 canvas -> 1080p output (the P0-6 shape); the pipeline line reports the
//!        per-frame compose pass GPU time and canvas copies so that change can be measured.
#![allow(clippy::field_reassign_with_default)]
use std::time::Duration;

use ferrous_core::{
    LinkCodec, LinkOutputSettings, LinkSourceTarget, RendererMode, SceneCollection, Settings,
    SourceConfig, TextAlign, Transform, VideoSettings,
};
use ferrous_engine::{Engine, PreviewConfig, FRAME_STAGES};

fn pct(v: &mut [f32], p: f32) -> f32 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f32 * p) as usize]
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secs: u64 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let gpu = a.get(2).is_some_and(|s| s == "gpu");
    let scene = a.get(3).map(String::as_str).unwrap_or("light");
    let heavy = scene == "heavy";
    // 4K canvas -> 1080p output: the shape P0-6 changes, kept here so the pipeline counters can
    // show the compose pass and copy cost at both ends of that decision.
    let uhd = scene == "4k";
    let (base_w, base_h) = if uhd { (3840, 2160) } else { (1920, 1080) };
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
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    // The 4k shape includes a 1080p encoder output: without one the only consumer is the 1280
    // preview, and P0-6 would (correctly) compose at 1280x720. Recording exercises the real shape.
    let record_dir = uhd.then(|| {
        let dir = std::env::temp_dir().join("ferrous-render-bench-4k");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        settings.record.folder = dir.clone();
        dir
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
    let engine = Engine::start(settings, scenes);
    let _record = record_dir
        .as_ref()
        .and_then(|_| match engine.start_recording() {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("4k bench: could not start the 1080p recording: {e:#}");
                None
            }
        });
    engine.set_preview_config(PreviewConfig {
        enabled: true,
        main: true,
        vertical: true,
        max_fps: 0,
        width: 1280,
        vertical_width: 540,
    });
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
    std::thread::sleep(Duration::from_secs(3)); // warm up
    let (pipe_before, pipe_frames_before) = engine.pipeline_counters();
    let lag0 = engine.status().lagged_frames;
    std::thread::sleep(Duration::from_secs(secs));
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
    println!(
        "{} {:<5} | {} | frame interval {imean:.2} ms (sd {isd:.2}, p99 {:.1}, max {:.1}), >25ms: {late} | work mean {wmean:.2} p95 {:.2} p99 {:.2} max {:.2} ms | lagged {}",
        if gpu { "GPU" } else { "CPU" },
        if uhd { "4k" } else if heavy { "heavy" } else { "light" },
        st.renderer,
        pct(&mut iv, 0.99), iv.last().copied().unwrap_or(0.0),
        pct(&mut wk.clone(), 0.95),
        pct(&mut wk.clone(), 0.99), { wk.sort_by(|a, b| a.partial_cmp(b).unwrap()); wk.last().copied().unwrap_or(0.0) },
        st.lagged_frames - lag0,
    );
    for (i, name) in FRAME_STAGES.iter().enumerate() {
        let mut v: Vec<f32> = ft.iter().map(|f| f.stages_ms[i]).collect();
        let m = mean(&v);
        println!(
            "    {name:<18} mean {m:6.2} ms  p99 {:6.2}  max {:6.2}",
            pct(&mut v, 0.99),
            v.last().copied().unwrap_or(0.0)
        );
    }
    let mut gpu: Vec<f32> = ft.iter().filter_map(|f| f.gpu_ms).collect();
    if !gpu.is_empty() {
        let m = mean(&gpu);
        println!(
            "    {:<18} mean {m:6.2} ms  p95 {:6.2}  max {:6.2}",
            "compose GPU",
            pct(&mut gpu, 0.95),
            gpu.last().copied().unwrap_or(0.0)
        );
    }
    let pipe_frames = pipe_frames_after.saturating_sub(pipe_frames_before);
    let pipe = pipe_after.since(&pipe_before);
    if pipe_frames == 0 {
        println!("    pipe/frame: counters unavailable (render thread not sampling)");
    } else {
        println!("    pipe/frame: {}", pipe.summary(pipe_frames));
    }
    if let Some(dir) = record_dir {
        engine.stop_recording();
        // Let FFmpeg finalise before removing the scratch folder.
        std::thread::sleep(Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(dir);
    }
}
