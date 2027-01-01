//! Vertical recording companion (`OutputMode::Both`): landscape mode leaves exactly one output,
//! `Both` produces both files, and a vertical-only failure never stops the main recording.
//! Drives the real engine and real FFmpeg children, the same way `output_recovery_e2e.rs` and
//! `record_e2e.rs` do; the failure test uses a real process kill (`taskkill`), not a mocked output.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ferrous_core::{
    OutputMode, RecordingFormat, RendererMode, SceneCollection, Settings, SourceConfig,
    VideoSettings,
};
use ferrous_engine::{Engine, EngineEvent};

fn have_ffmpeg() -> bool {
    // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
    // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
    // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(have_ffmpeg_uncached)
}

fn have_ffmpeg_uncached() -> bool {
    let available = Command::new("ffprobe").arg("-version").output().is_ok()
        && Command::new("ffmpeg").arg("-version").output().is_ok();
    if available {
        // The app prewarms the `-thread_queue_size` probe at engine start; these tests start
        // outputs through the engine without that startup, so on a build that refuses the option
        // in front of an input (the pinned CI FFmpeg) every output fails at input open.
        ferrous_output::prewarm_ffmpeg(Path::new("ffmpeg"));
    }
    available
}

/// 320x180 landscape canvas, 180x320 vertical canvas (the same 16:9/9:16 pairing the app ships),
/// CPU renderer for determinism, no audio devices (CI has none).
fn small_settings(dir: &Path, vertical_too: bool) -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer: RendererMode::Cpu,
        vertical: Some((180, 320)),
        conversion: ferrous_core::ConversionMode::Ferrous,
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = dir.to_path_buf();
    settings.record.format = RecordingFormat::Mkv;
    settings.record.encoder.encoder = "libx264".into();
    settings.record.encoder.preset = String::new();
    // The mode is the switch; `vertical_too` is only the legacy field a v1 profile carried.
    settings.output = if vertical_too {
        OutputMode::Both
    } else {
        OutputMode::Landscape
    };
    settings.record.vertical_too = vertical_too;
    settings
}

fn scenes() -> SceneCollection {
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 640,
            height: 360,
        },
    );
    scenes
}

fn wait_for<T>(what: &str, f: impl FnMut() -> Option<T>) -> T {
    wait_up_to(Duration::from_secs(30), what, f)
}

fn wait_up_to<T>(bound: Duration, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + bound;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Records for `time`, counted from when FFmpeg has taken its first picture. A swamped runner can
/// need longer to start it than a stop waits for it (15 s), and the recording is then lost before
/// it began.
fn record_for(engine: &Engine, time: Duration) {
    // It is started twice: once to ask what it can do, then to record.
    let bound = Duration::from_secs(90);
    wait_up_to(bound, "FFmpeg to take the first picture", || {
        (engine.status().recording.frames_written > 0).then_some(())
    });
    std::thread::sleep(time);
}

/// Waits for the recording to be saved, and fails at once with the reason when it is not.
fn wait_saved(engine: &Engine) {
    wait_for("the recording to be saved", || {
        engine.drain_events().into_iter().find_map(|e| match e {
            EngineEvent::Info(m) if m.contains("Recording saved") => Some(()),
            EngineEvent::Error(e) => panic!("the recording was not saved: {e}"),
            _ => None,
        })
    });
}

/// Terminates an output's FFmpeg process the way an encoder crash would (see
/// `output_recovery_e2e.rs::kill_output`, duplicated here rather than shared, matching this test
/// suite's existing per-file convention).
#[cfg(windows)]
fn kill_output(engine: &Engine, label: &str) -> u32 {
    let pid = wait_for(label, || {
        engine
            .output_pids()
            .into_iter()
            .find(|(name, _)| name == label)
            .map(|(_, pid)| pid)
    });
    let status = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output()
        .expect("taskkill");
    assert!(
        status.status.success(),
        "taskkill failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    pid
}

fn probe_dims(path: &Path) -> (u32, u32) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .expect("ffprobe");
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.trim().split(',');
    let w: u32 = it.next().unwrap().parse().unwrap();
    let h: u32 = it.next().unwrap().parse().unwrap();
    (w, h)
}

/// Req: "option off = exactly one output" — the vertical file is never created, and the engine
/// never reports a vertical output as active.
#[test]
fn vertical_too_off_leaves_exactly_one_file() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-vrec-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::start(small_settings(&dir, false), scenes());
    wait_for("the first frame", || engine.preview());

    let main = engine.start_recording().expect("start recording");
    record_for(&engine, Duration::from_millis(1500));
    assert!(
        !engine.status().recording_vertical.active,
        "the vertical companion must not start when vertical_too is off"
    );
    engine.stop_recording();
    wait_saved(&engine);

    assert!(main.exists(), "the main file must exist");
    let vertical = ferrous_output::vertical_recording_path(&main);
    assert!(
        !vertical.exists(),
        "no vertical file must exist when the option is off: {vertical:?}"
    );
}

/// Req #2/#3: both files are written, zero-copy (the test only checks the *product* — both files
/// valid, right orientation — not the zero-copy path itself, which needs a GPU renderer this CPU
/// test doesn't exercise), and the lifecycle finalises both on stop.
#[test]
fn vertical_too_on_produces_both_files() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-vrec-on-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::start(small_settings(&dir, true), scenes());
    wait_for("the first frame", || engine.preview());

    let main = engine.start_recording().expect("start recording");
    wait_for("the vertical companion to start", || {
        engine.status().recording_vertical.active.then_some(())
    });
    let vertical = engine
        .status()
        .recording_vertical_path
        .clone()
        .expect("recording_vertical_path once active");
    assert_eq!(
        vertical,
        ferrous_output::vertical_recording_path(&main),
        "the documented -vertical naming convention"
    );
    record_for(&engine, Duration::from_millis(2500));
    engine.stop_recording();

    let mut events = Vec::new();
    let (mut main_saved, mut vertical_saved) = (false, false);
    wait_for("both files to be saved", || {
        events.extend(engine.drain_events());
        for e in &events {
            if let EngineEvent::Info(m) = e {
                if m.contains("Recording saved") {
                    main_saved = true;
                }
                if m.contains("Vertical recording saved") {
                    vertical_saved = true;
                }
            }
            if let EngineEvent::Error(e) = e {
                panic!("unexpected error: {e}");
            }
        }
        (main_saved && vertical_saved).then_some(())
    });

    assert!(main.exists() && vertical.exists());
    let (mw, mh) = probe_dims(&main);
    let (vw, vh) = probe_dims(&vertical);
    assert!(mw > mh, "the main file is landscape: {mw}x{mh}");
    assert!(vh > vw, "the vertical file is portrait: {vw}x{vh}");
}

/// `OutputMode::Vertical`: the primary file **is** the vertical one and no companion is written
/// (writing one would duplicate the picture).
#[test]
fn vertical_mode_writes_one_vertical_file_and_no_companion() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-vrec-vertical-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir, false);
    settings.output = OutputMode::Vertical;
    let engine = Engine::start(settings, scenes());
    wait_for("the first frame", || engine.preview());

    let main = engine.start_recording().expect("start recording");
    record_for(&engine, Duration::from_millis(1500));
    assert!(
        !engine.status().recording_vertical.active,
        "Vertical mode has no companion: the primary is the vertical file"
    );
    assert_eq!(
        engine.status().recording_path.as_deref(),
        Some(main.as_path())
    );
    engine.stop_recording();
    wait_saved(&engine);

    assert!(main.exists(), "the one file must exist");
    assert!(
        !ferrous_output::vertical_recording_path(&main).exists(),
        "no -vertical companion may be written in Vertical mode"
    );
    let (w, h) = probe_dims(&main);
    assert!(h > w, "the primary file is portrait: {w}x{h}");
}

/// Req #3: "a failure of the vertical file must not kill the main recording". Kills the vertical
/// output's real FFmpeg process and checks the main recording is still running afterwards, with a
/// warning event naming the vertical failure (not an error that fails the whole recording).
#[cfg(windows)]
#[test]
fn vertical_failure_does_not_stop_the_main_recording() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-vrec-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::start(small_settings(&dir, true), scenes());
    wait_for("the first frame", || engine.preview());

    let main = engine.start_recording().expect("start recording");
    wait_for("the vertical companion to start", || {
        engine.status().recording_vertical.active.then_some(())
    });
    std::thread::sleep(Duration::from_millis(1000));

    kill_output(&engine, "Vertical recording encoder");

    let mut events = Vec::new();
    wait_for("the vertical failure to be noticed", || {
        events.extend(engine.drain_events());
        (!engine.status().recording_vertical.active).then_some(())
    });
    // The main recording is untouched: still active, still the same file, no retry state of its
    // own was disturbed.
    assert!(
        engine.is_recording(),
        "the main recording must still be running"
    );
    assert!(engine.status().recording.active);
    assert_eq!(
        engine.status().recording_path.as_deref(),
        Some(main.as_path())
    );

    let warned = events
        .iter()
        .any(|e| matches!(e, EngineEvent::Error(m) if m.contains("Vertical recording stopped")));
    assert!(
        warned,
        "expected a 'Vertical recording stopped' event; got: {events:#?}"
    );

    // The main file keeps recording for a bit longer and stops cleanly.
    record_for(&engine, Duration::from_millis(1500));
    assert!(
        engine.status().recording.active,
        "still recording after the vertical failure"
    );
    engine.stop_recording();
    wait_for("the main recording to be saved", || {
        engine
            .drain_events()
            .into_iter()
            .find(|e| matches!(e, EngineEvent::Info(m) if m.contains("Recording saved")))
    });
    let bytes = std::fs::metadata(&main).expect("main file exists").len();
    assert!(bytes > 0, "the main recording must have real content");
}
