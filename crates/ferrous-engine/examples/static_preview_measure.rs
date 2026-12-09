//! Lever A measurement: how many compose passes a still scene costs, and that a moving one still
//! composes. Starts a headless engine per source, samples the pipeline counters, and prints the
//! per-frame numbers. `FERROUS_STATIC_SKIP=0` measures the old behaviour through the same binary.
//!
//! `cargo run -p ferrous-engine --example static_preview_measure`
#![allow(clippy::field_reassign_with_default)] // settings are tweaked one at a time

use std::time::{Duration, Instant};

use ferrous_core::{RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings};
use ferrous_engine::Engine;

fn settings() -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 1920,
        base_height: 1080,
        output_width: 1920,
        output_height: 1080,
        fps: 60,
        renderer: RendererMode::Auto,
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings
}

fn measure(name: &str, source: SourceConfig, secs: u64) {
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(name, source);
    let engine = Engine::start(settings(), scenes);
    std::thread::sleep(Duration::from_secs(2));
    let before = engine.status();
    let started = Instant::now();
    let mut published = 0u64;
    let mut last_preview = engine.preview().map(|p| p.serial);
    while started.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_millis(2));
        let serial = engine.preview().map(|p| p.serial);
        if serial != last_preview {
            last_preview = serial;
            published += 1;
        }
    }
    let after = engine.status();
    let frames = after.pipeline_frames.saturating_sub(before.pipeline_frames);
    let passes = after
        .pipeline
        .compose_passes
        .saturating_sub(before.pipeline.compose_passes);
    let draws = after
        .pipeline
        .compose_draws
        .saturating_sub(before.pipeline.compose_draws);
    let skips = after
        .pipeline
        .compose_skips
        .saturating_sub(before.pipeline.compose_skips);
    println!(
        "{name:<14} {frames:>4} frames in {secs}s | compose passes {passes:>4} ({:.2}/frame), draws {draws:>4}, skips {skips:>4} | preview published {published:>4} ({:.1}/s) | renderer {} gpu_ms {:?}",
        passes as f64 / frames.max(1) as f64,
        published as f64 / secs as f64,
        after.renderer,
        after.gpu_ms,
    );
}

fn main() {
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);
    let static_skip =
        std::env::var_os("FERROUS_STATIC_SKIP").is_none_or(|v| v.is_empty() || v != "0");
    println!("static gate: {}", if static_skip { "on" } else { "off" });
    measure(
        "static colour",
        SourceConfig::Color {
            bgra: [30, 60, 90, 255],
            width: 1920,
            height: 1080,
        },
        secs,
    );
    measure(
        "moving bars",
        SourceConfig::TestPattern {
            width: 1920,
            height: 1080,
        },
        secs,
    );
}
