//! S6 measurement: how much of `Engine::start` is plugin discovery.
//!
//! Run the same binary twice, once with an empty plugin folder and once with plugin DLLs in
//! `<FERROUS_CONFIG_DIR>\plugins`, and compare. The delta is the launch-path cost of discovery;
//! after S6 the delta should be noise and the `[startup] plugins:` line carries the scan time.
//!
//! It is its own test binary with a single test so the process-wide `Once` that loads plugins is
//! fresh for every run: `cargo test -p ferrous-engine --test startup_s6_marks -- --nocapture`.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::time::Instant;

use ferrous_core::{RendererMode, SceneCollection, Settings, VideoSettings};
use ferrous_engine::Engine;

#[test]
fn engine_start_marks() {
    // Print every log line, so the run shows the plugin lines (and, after S6, the evidence line).
    struct Printer;
    impl log::Log for Printer {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            println!("LOG {} {}", r.level(), r.args());
        }
        fn flush(&self) {}
    }
    static PRINTER: Printer = Printer;
    let _ = log::set_logger(&PRINTER);
    log::set_max_level(log::LevelFilter::Info);

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 640,
        output_height: 360,
        fps: 30,
        renderer: RendererMode::Cpu,
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    let scenes = SceneCollection::default();

    let dir = ferrous_plugins::default_dirs();
    let root = std::env::var("FERROUS_CONFIG_DIR").unwrap_or_default();
    let count = std::fs::read_dir(std::path::Path::new(&root).join("plugins"))
        .map(|d| {
            d.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "dll"))
                .count()
        })
        .unwrap_or(0);
    println!("MARK plugin dirs {dir:?}, {count} dll(s)");

    let t0 = Instant::now();
    let engine = Engine::start(settings, scenes);
    let start_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("MARK engine start {start_ms:.1} ms");
    // Whether the scan was still running when the engine was already up: that is the point of S6.
    let still_scanning = ferrous_plugins::is_scanning();
    println!("MARK scanning when start returned {still_scanning}");
    // Then wait only so this run can report what the scan found.
    ferrous_plugins::wait_for_scan(std::time::Duration::from_secs(60));
    println!("MARK plugins listed {}", ferrous_plugins::list().len());
    if let Some(report) = ferrous_plugins::scan_report() {
        println!("MARK scan report {:?}", report);
        println!("MARK evidence {}", report.evidence_line());
    }
    drop(engine);
}
