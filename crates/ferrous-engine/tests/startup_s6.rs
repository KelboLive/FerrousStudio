//! S6 (docs/archive/STARTUP-UI-BUDGET.md): plugin discovery is off the launch path.
//!
//! The engine starts with an empty plugin registry and a scan on a worker. A scene item that uses
//! a plugin is *pending* until the scan publishes it — not broken — and a plugin that really isn't
//! installed still surfaces an error. This binary runs one engine, because the scan is one per
//! process.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ferrous_core::{RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings};
use ferrous_engine::Engine;

// --- Log capture: the evidence line is part of the acceptance ---------------------------------

static LINES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if let Some(lines) = LINES.get() {
            lines.lock().unwrap().push(format!("{}", record.args()));
        }
    }
    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

fn capture_logs() {
    LINES.get_or_init(|| Mutex::new(Vec::new()));
    let _ = log::set_logger(&CAPTURE);
    log::set_max_level(log::LevelFilter::Info);
}

fn logged() -> Vec<String> {
    LINES
        .get()
        .map(|l| l.lock().unwrap().clone())
        .unwrap_or_default()
}

// --- Plugin fixture ---------------------------------------------------------------------------

/// The example plugin, built on demand.
fn example_dll() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or(root.join("target"));
    let name = if cfg!(windows) {
        "ferrous_example_plugin.dll"
    } else if cfg!(target_os = "macos") {
        "libferrous_example_plugin.dylib"
    } else {
        "libferrous_example_plugin.so"
    };
    let path = target.join("debug").join(name);
    if !path.exists() {
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "-q", "-p", "ferrous-example-plugin"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert!(path.is_file(), "no example plugin at {}", path.display());
    path
}

/// Copies the example plugin with renamed ids (`example.` → `prefix.`), so several distinct
/// plugins can live in one folder without a second fixture crate.
fn copy_as(src: &Path, dst: &Path, prefix: &str) {
    let mut bytes = std::fs::read(src).unwrap();
    let from = b"example.";
    let to = format!("{prefix}.").into_bytes();
    assert_eq!(to.len(), from.len(), "the patch must keep the file size");
    let mut patched = 0;
    for i in 0..bytes.len().saturating_sub(from.len()) {
        if &bytes[i..i + from.len()] == from {
            bytes[i..i + from.len()].copy_from_slice(&to);
            patched += 1;
        }
    }
    assert!(patched > 0, "plugin ids not found in {}", src.display());
    std::fs::write(dst, bytes).unwrap();
}

#[test]
fn plugin_sources_are_pending_until_the_scan_publishes() {
    capture_logs();
    let base = std::env::temp_dir().join(format!(
        "ferrous-s6-engine-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let plugins = base.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    assert_eq!("s6case1".len(), 7, "the patch must keep the file size");
    copy_as(&example_dll(), &plugins.join("a_good.dll"), "s6case1");
    copy_as(&example_dll(), &plugins.join("b_good.dll"), "s6case2");
    std::fs::write(plugins.join("z_broken.dll"), b"this is not a plugin").unwrap();
    // The engine's `default_dirs()` (and the scan cache) follow this.
    std::env::set_var("FERROUS_CONFIG_DIR", &base);
    assert!(!base.join("plugins.cache.json").exists(), "cold cache");

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 320,
        base_height: 180,
        output_width: 320,
        output_height: 180,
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
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let gradient = scenes.add_item(
        "Gradient",
        SourceConfig::Plugin {
            plugin: "s6case1.gradient".into(),
            settings: r#"{"width":32,"height":16}"#.into(),
        },
    );
    let missing = scenes.add_item(
        "Missing",
        SourceConfig::Plugin {
            plugin: "s6case9.none".into(),
            settings: String::new(),
        },
    );

    let began = Instant::now();
    let engine = Engine::start(settings, scenes);
    let start_ms = began.elapsed().as_secs_f64() * 1000.0;
    println!("engine start: {start_ms:.1} ms");
    // The 1.5 s launch budget is **measured** here and judged in `STARTUP-UI-BUDGET.md` §1; the
    // marks probe (`startup_s6_marks`) prints the same number. It is not asserted on this box: a
    // shared machine with twelve test binaries and an antivirus scan misses 1.5 s without the
    // engine being wrong (`HUNT-TESTS` §2 #1). What this guards is the property the budget exists
    // for - the start must not block on the plugin scan. A scan that blocked it would take
    // seconds, so 5 s catches the regression and load cannot reach it.
    assert!(
        start_ms < 5000.0,
        "engine start took {start_ms:.1} ms: a scan blocking the start, not a slow machine"
    );

    // The plugin source becomes usable once the scan publishes the plugin, with the size it was
    // configured with and no error: it was pending, never "isn't installed".
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut gradient_info = None;
    while Instant::now() < deadline {
        gradient_info = engine.source_info(gradient);
        if matches!(&gradient_info, Some((size, None)) if *size == (32, 16)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("gradient source: {gradient_info:?}");
    assert!(
        matches!(&gradient_info, Some((size, None)) if *size == (32, 16)),
        "the plugin source is pending until the scan publishes it, then runs: {gradient_info:?}"
    );

    // A plugin that isn't installed still fails visibly, with the same message as before S6.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut missing_error = None;
    while Instant::now() < deadline {
        missing_error = engine
            .source_info(missing)
            .and_then(|(_, error)| error.filter(|e| e.contains("isn't installed")));
        if missing_error.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        missing_error.is_some(),
        "a missing plugin still surfaces an error"
    );

    // The broken library is reported as an engine event, as the synchronous load did.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut broken_event = None;
    while Instant::now() < deadline && broken_event.is_none() {
        for event in engine.drain_events() {
            if let ferrous_engine::EngineEvent::Error(message) = event {
                if message.contains("z_broken.dll") {
                    broken_event = Some(message);
                }
            }
        }
        if broken_event.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(
        broken_event.is_some(),
        "a broken library is reported: {broken_event:?}"
    );

    // The scan's report and its one evidence line.
    assert!(
        ferrous_plugins::wait_for_scan(Duration::from_secs(10)),
        "the scan finished"
    );
    let report = ferrous_plugins::scan_report().expect("a finished scan");
    println!("{}", report.evidence_line());
    assert_eq!(report.found, 6, "two libraries, three plugins each");
    assert_eq!(report.cached, 0, "cold cache");
    assert_eq!(report.failed, 1, "the broken library");
    let lines = logged();
    let evidence: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("[startup] plugins: "))
        .collect();
    assert_eq!(evidence.len(), 1, "one line per launch: {lines:?}");
    assert_eq!(*evidence[0], report.evidence_line());
    assert!(evidence[0].contains("6 found (0 cached) in "));

    drop(engine);
    let _ = std::fs::remove_dir_all(&base);
}
