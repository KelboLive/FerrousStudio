//! A rehearsal through the real engine and a real FFmpeg: it is made like the stream, it reads the
//! canvas the stream would, and a recording running beside it is left alone.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ferrous_core::{
    OutputMode, RecordingFormat, RendererMode, SceneCollection, Settings, SourceConfig,
};
use ferrous_engine::{rehearsal_path, Engine, StartCancel};

fn have_ffmpeg() -> bool {
    let runs = |name| Command::new(name).arg("-version").output().is_ok();
    let available = runs("ffmpeg") && runs("ffprobe");
    if available {
        ferrous_output::prewarm_ffmpeg(Path::new("ffmpeg"));
    }
    available
}

fn settings(dir: &Path) -> Settings {
    let mut s = Settings::default();
    s.video.base_width = 640;
    s.video.base_height = 360;
    s.video.output_width = 320;
    s.video.output_height = 180;
    s.video.fps = 30;
    s.video.renderer = RendererMode::Cpu;
    s.video.vertical = Some((180, 320));
    s.video.zero_copy_encoding = false;
    s.video.gpu_preview = false;
    s.audio.desktop_enabled = false;
    s.audio.mic_enabled = false;
    // Nothing listens there: a rehearsal that tried to connect would fail.
    s.stream.server = "rtmp://127.0.0.1:9/app".into();
    s.stream.encoder.encoder = "libx264".into();
    s.stream.encoder.preset = String::new();
    s.record.encoder = s.stream.encoder.clone();
    s.record.folder = dir.to_path_buf();
    s.record.format = RecordingFormat::Mkv;
    s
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

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Width, height and seconds of the picture, and whether there is sound.
fn probe(path: &Path) -> (String, f32, bool) {
    let ask = |args: &[&str]| {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-of", "csv=p=0"])
            .args(args)
            .arg(path)
            .output()
            .expect("ffprobe");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let size = ask(&[
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
    ]);
    let secs = ask(&["-show_entries", "format=duration"]);
    let sound = ask(&["-select_streams", "a", "-show_entries", "stream=codec_name"]);
    (size, secs.parse().unwrap_or(0.0), sound == "aac")
}

// One test: there is one rehearsal file to a process.
#[test]
fn a_rehearsal_is_made_like_the_stream_and_leaves_a_recording_alone() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-rehearse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    for (mode, size) in [
        (OutputMode::Landscape, "320,180"),
        (OutputMode::Vertical, "180,320"),
    ] {
        let mut s = settings(&dir);
        s.output = mode;
        let engine = Engine::start(s, scenes());
        wait_for("the first frame", || engine.preview().is_some());
        let recording = engine.start_recording().expect("start recording");
        wait_for("the recording", || {
            engine.status().recording.frames_written > 0
        });

        let plan = engine
            .control()
            .start_rehearsal(&StartCancel::new())
            .expect("start rehearsal");
        assert_eq!(plan.vertical, mode == OutputMode::Vertical);
        assert!(
            engine
                .control()
                .start_rehearsal(&StartCancel::new())
                .is_err(),
            "one at a time"
        );
        wait_for("the rehearsal", || {
            engine.status().rehearsal.frames_written > 45
        });
        engine
            .control()
            .stop_rehearsal()
            .recv_timeout(Duration::from_secs(90))
            .expect("the rehearsal stops")
            .expect("its file is complete");
        let status = engine.status();
        assert!(!status.rehearsal.active);
        assert!(status.recording.active, "the recording goes on");
        assert!(!engine.is_streaming());

        let (got, secs, sound) = probe(&rehearsal_path());
        assert_eq!(got, size);
        assert!(secs > 1.0, "{secs} s");
        assert!(sound);

        engine
            .stop_recording()
            .recv_timeout(Duration::from_secs(90))
            .expect("the recording stops")
            .expect("the recording is saved");
        assert!(probe(&recording).1 > 1.0);
        let _ = std::fs::remove_file(rehearsal_path());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
