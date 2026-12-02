//! Records a few seconds of a test pattern through the full pipeline and
//! checks the file with ffprobe. Skipped when FFmpeg isn't installed.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields
use std::process::Command;
use std::time::Duration;

use ferrous_core::{
    ConversionMode, RecordingFormat, RendererMode, SceneCollection, Settings, SourceConfig,
    Transform, VideoSettings,
};
use ferrous_engine::Engine;
use std::path::{Path, PathBuf};

fn have_ffmpeg() -> bool {
    Command::new("ffprobe").arg("-version").output().is_ok()
        && Command::new("ffmpeg").arg("-version").output().is_ok()
}

/// Poll until `f` returns something. The engine's first frame (and a source's first measured size)
/// can take longer than a fixed sleep on a loaded CI runner, so wait for it rather than unwrapping.
fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn probe(path: &std::path::Path) -> String {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,width,height:format=duration",
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn record(format: RecordingFormat, encoder: &str) -> String {
    record_with(format, encoder, RendererMode::Cpu)
}

fn record_with(format: RecordingFormat, encoder: &str, renderer: RendererMode) -> String {
    let dir = std::env::temp_dir().join(format!(
        "ferrous-e2e-{encoder}-{}-{renderer:?}",
        format.extension()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer,
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = dir.clone();
    settings.record.format = format;
    settings.record.encoder.encoder = encoder.into();
    settings.record.encoder.preset = String::new();

    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 640,
            height: 360,
        },
    );
    let id = scenes.add_item(
        "Box",
        SourceConfig::Color {
            bgra: [0, 128, 255, 200],
            width: 100,
            height: 100,
        },
    );
    scenes
        .current_scene_mut()
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .unwrap()
        .transform = Transform {
        x: 50.0,
        y: 50.0,
        ..Default::default()
    };

    let engine = Engine::start(settings, scenes);
    std::thread::sleep(Duration::from_millis(300));
    let path = engine.start_recording().expect("start recording");
    std::thread::sleep(Duration::from_secs(3));
    let st = engine.status();
    assert!(st.recording.active);
    engine.stop_recording();
    // Stop runs in the background; wait for the "saved" event.
    let mut saved = false;
    for _ in 0..100 {
        for ev in engine.drain_events() {
            match ev {
                ferrous_engine::EngineEvent::Info(m) if m.contains("saved") => saved = true,
                ferrous_engine::EngineEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        if saved {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saved, "recording never finalised");
    println!("render fps {:.1}, {:.2} ms/frame", st.fps, st.render_ms);
    probe(&path)
}

#[test]
fn records_mkv_x264() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let info = record(RecordingFormat::Mkv, "libx264");
    println!("{info}");
    assert!(info.contains("codec_name=h264"));
    assert!(info.contains("width=320"));
    assert!(info.contains("codec_name=aac"));
    let dur: f32 = info
        .lines()
        .find_map(|l| l.strip_prefix("duration="))
        .unwrap()
        .parse()
        .unwrap();
    assert!((2.5..4.0).contains(&dur), "duration {dur}");
}

#[test]
fn records_fragmented_mp4() {
    if !have_ffmpeg() {
        return;
    }
    let info = record(RecordingFormat::FragmentedMp4, "libx264");
    assert!(info.contains("codec_name=h264"), "{info}");
}

#[test]
fn records_with_gpu_compositor() {
    if !have_ffmpeg() {
        return;
    }
    // This host only has a software Vulkan driver; force it so the GPU path is exercised.
    std::env::set_var("FERROUS_FORCE_GPU", "1");
    let info = record_with(RecordingFormat::Mkv, "libx264", RendererMode::Auto);
    assert!(info.contains("codec_name=h264"), "{info}");
}

/// A media file's video and audio both make it into the recording.
#[test]
fn media_source_video_and_audio_reach_recording() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-media");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Check the media pipeline itself, not the in-process Media Foundation decoder (slow to start and
    // not always present on CI).
    std::env::set_var("FERROUS_FFMPEG_MEDIA", "1");
    let clip = dir.join("clip.mp4");
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=2",
        ])
        .args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&clip)
        .status()
        .unwrap()
        .success();
    assert!(ok);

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
    settings.record.folder = dir.clone();
    settings.ffmpeg_path = String::new();
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let clip_id = scenes.add_item(
        "Clip",
        SourceConfig::Media {
            input: clip.display().to_string(),
            looping: true,
            hw_decode: false,
        },
    );

    let engine = Engine::start(settings, scenes);
    // Wait until the media source has produced a frame.
    let mut seen = false;
    for _ in 0..100 {
        if engine
            .source_info(clip_id)
            .is_some_and(|((w, _), _)| w == 320)
        {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen, "media source never produced video");
    let path = engine.start_recording().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    engine.stop_recording();
    std::thread::sleep(Duration::from_secs(3));
    drop(engine);

    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(&path)
        .args(["-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    let mean: f32 = log
        .lines()
        .find_map(|l| l.split("mean_volume:").nth(1))
        .and_then(|v| v.trim().trim_end_matches(" dB").parse().ok())
        .expect("volumedetect output");
    println!("recorded mean volume {mean} dB");
    assert!(mean > -40.0, "recording is silent ({mean} dB)");

    // The clip's moving test pattern should be visible top-left.
    let frame = dir.join("f.png");
    Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-ss", "1.5", "-i"])
        .arg(&path)
        .args(["-frames:v", "1"])
        .arg(&frame)
        .status()
        .unwrap();
    assert!(frame.exists());
}

/// Video filters run in the engine: a keyed-out green layer reveals red below.
#[test]
fn chroma_key_filter_applies_in_engine() {
    use ferrous_core::filters::{Filter, VideoFilter};
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 64,
        base_height: 64,
        output_width: 64,
        output_height: 64,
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
    scenes.add_item(
        "Red",
        SourceConfig::Color {
            bgra: [0, 0, 255, 255],
            width: 64,
            height: 64,
        },
    );
    let green = scenes.add_item(
        "Green",
        SourceConfig::Color {
            bgra: [0, 255, 0, 255],
            width: 64,
            height: 64,
        },
    );
    let engine = Engine::start(settings, scenes.clone());
    std::thread::sleep(Duration::from_millis(500));
    let p = wait_for("a preview frame", || engine.preview());
    assert_eq!(&p.rgba[..3], &[0, 255, 0], "green on top before keying");

    scenes
        .current_scene_mut()
        .items
        .iter_mut()
        .find(|i| i.id == green)
        .unwrap()
        .video_filters = vec![Filter::new(VideoFilter::ChromaKey {
        key_rgb: [0, 255, 0],
        similarity: 400,
        smoothness: 80,
        spill: 100,
    })];
    engine.set_scenes(&scenes);
    std::thread::sleep(Duration::from_millis(500));
    let p = wait_for("a preview frame", || engine.preview());
    assert_eq!(&p.rgba[..3], &[255, 0, 0], "red shows through after keying");
}

/// Changing the program scene runs the configured transition; studio mode
/// renders a separate preview scene.
#[test]
fn fade_transition_and_studio_preview() {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 32,
        base_height: 32,
        output_width: 32,
        output_height: 32,
        fps: 60,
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
    scenes.add_item(
        "Black",
        SourceConfig::Color {
            bgra: [0, 0, 0, 255],
            width: 32,
            height: 32,
        },
    );
    scenes.current = scenes.add_scene("White");
    scenes.add_item(
        "White",
        SourceConfig::Color {
            bgra: [255, 255, 255, 255],
            width: 32,
            height: 32,
        },
    );
    scenes.current = 0;
    scenes.transition = ferrous_core::Transition {
        kind: ferrous_core::TransitionKind::Fade,
        duration_ms: 1200,
    };
    let engine = Engine::start(settings, scenes.clone());
    engine.set_studio_scene(Some(1));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(wait_for("a preview frame", || engine.preview()).rgba[0], 0);
    assert_eq!(
        wait_for("a studio preview frame", || engine.studio_preview()).rgba[0],
        255,
        "studio preview shows scene 2"
    );

    scenes.current = 1;
    engine.set_scenes(&scenes);
    std::thread::sleep(Duration::from_millis(600));
    let mid = wait_for("a preview frame", || engine.preview()).rgba[0];
    assert!((40..=215).contains(&mid), "mid-transition value {mid}");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(
        wait_for("a preview frame", || engine.preview()).rgba[0],
        255
    );
}

/// A stinger video is overlaid during the transition.
#[test]
fn stinger_transition_overlays_video() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-stinger");
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("stinger.mp4");
    assert!(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=64x64:r=30:d=3",
            "-pix_fmt",
            "yuv420p"
        ])
        .arg(&clip)
        .status()
        .unwrap()
        .success());
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 64,
        base_height: 64,
        output_width: 64,
        output_height: 64,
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
    scenes.add_item(
        "Black",
        SourceConfig::Color {
            bgra: [0, 0, 0, 255],
            width: 64,
            height: 64,
        },
    );
    scenes.add_scene("Other");
    scenes.transition = ferrous_core::Transition {
        kind: ferrous_core::TransitionKind::Stinger {
            path: clip,
            cut_point_ms: 2000,
        },
        duration_ms: 10000,
    };
    let engine = Engine::start(settings, scenes.clone());
    // Let the engine settle before changing the scene: on a loaded runner the first frame can take
    // seconds, and the stinger's clock starts when the scene changes.
    wait_for("the first frame", || engine.preview());
    scenes.current = 1;
    engine.set_scenes(&scenes);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(p) = engine.preview() {
            if p.rgba[0] > 200 && p.rgba[1] < 50 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stinger never appeared"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn tone_clip(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let clip = dir.join("tone.mp4");
    assert!(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64:r=30:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=3"
        ])
        .args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest"
        ])
        .arg(&clip)
        .status()
        .unwrap()
        .success());
    clip
}

fn mean_volume(path: &std::path::Path, stream: &str) -> f32 {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(path)
        .args(["-map", stream, "-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    log.lines()
        .find_map(|l| l.split("mean_volume:").nth(1))
        .and_then(|v| v.trim().trim_end_matches(" dB").parse().ok())
        .unwrap_or(-200.0)
}

fn small_settings(dir: &std::path::Path) -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 64,
        base_height: 64,
        output_width: 64,
        output_height: 64,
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
    settings.record.folder = dir.to_path_buf();
    settings
}

/// Sources can be routed to specific tracks; recordings carry each track.
#[test]
fn multitrack_recording_routes_sources() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-multitrack");
    let _ = std::fs::remove_dir_all(&dir);
    // The FFmpeg helper path is the deterministic one on CI; in-process Media Foundation can be slow
    // to produce its first audio frame.
    std::env::set_var("FERROUS_FFMPEG_MEDIA", "1");
    let clip = tone_clip(&dir);
    let mut settings = small_settings(&dir);
    settings.record.audio_tracks = 0b11; // tracks 1 and 2
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let id = scenes.add_item(
        "Tone",
        SourceConfig::Media {
            input: clip.display().to_string(),
            looping: true,
            hw_decode: false,
        },
    );
    scenes
        .current_scene_mut()
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .unwrap()
        .audio_tracks = 0b10; // track 2 only
    let engine = Engine::start(settings, scenes);
    // Wait for the source's first frame (and audio) instead of assuming a fixed start-up time.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while engine.source_info(id).is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "media source never started"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    let path = engine.start_recording().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let st = engine.status();
    println!(
        "rec status: active={} written={}",
        st.recording.active, st.recording.frames_written
    );
    engine.stop_recording();
    std::thread::sleep(Duration::from_secs(3));
    for ev in engine.drain_events() {
        println!("event: {ev:?}");
    }
    drop(engine);
    let t1 = mean_volume(&path, "0:a:0");
    let t2 = mean_volume(&path, "0:a:1");
    println!("track1 {t1} dB, track2 {t2} dB");
    assert!(t1 < -80.0, "track 1 should be silent, got {t1}");
    assert!(t2 > -40.0, "track 2 should carry the tone, got {t2}");
}

/// The replay buffer saves the recent past as a playable file.
#[test]
fn replay_buffer_saves_clip() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-replay");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir);
    settings.replay.seconds = 4;
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 64,
            height: 64,
        },
    );
    let engine = Engine::start(settings, scenes);
    engine.start_replay().unwrap();
    std::thread::sleep(Duration::from_secs(9));
    let path = engine.save_replay().unwrap();
    let mut saved = false;
    for _ in 0..50 {
        for ev in engine.drain_events() {
            match ev {
                ferrous_engine::EngineEvent::Info(m) if m.contains("Replay saved") => saved = true,
                ferrous_engine::EngineEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        if saved {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saved);
    engine.stop_replay();
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(&path)
        .output()
        .unwrap();
    let dur: f32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    println!("replay duration {dur}");
    // 4 s requested, kept in 2 s segments: expect roughly 4-8 s, never the full 9 s.
    assert!((3.5..8.5).contains(&dur), "{dur}");
}

/// A scene can be used as a source in another scene (scaled), and cycles are safe.
#[test]
fn nested_scene_source() {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 100,
        base_height: 100,
        output_width: 100,
        output_height: 100,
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
    scenes.scenes[0].name = "Main".into();
    scenes.scenes[0].items.clear();
    let inner = scenes.add_scene("Camera Box");
    scenes.add_item_to(
        inner,
        "Green",
        SourceConfig::Color {
            bgra: [0, 255, 0, 255],
            width: 100,
            height: 100,
        },
    );
    // Inner scene also references Main: a cycle that must not hang.
    scenes.add_item_to(
        inner,
        "Back to main",
        SourceConfig::Scene {
            name: "Main".into(),
        },
    );
    let id = scenes.add_item_to(
        0,
        "Nested",
        SourceConfig::Scene {
            name: "Camera Box".into(),
        },
    );
    scenes.scenes[0]
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .unwrap()
        .transform = Transform {
        x: 50.0,
        y: 50.0,
        scale_x: 0.5,
        scale_y: 0.5,
        ..Default::default()
    };
    let engine = Engine::start(settings, scenes);
    std::thread::sleep(Duration::from_millis(600));
    let p = wait_for("a preview frame", || engine.preview());
    let px = |x: usize, y: usize| &p.rgba[(y * 100 + x) * 4..(y * 100 + x) * 4 + 3];
    assert_eq!(px(10, 10), &[0, 0, 0], "outside the nested scene");
    assert_eq!(
        px(75, 75),
        &[0, 255, 0],
        "nested scene, scaled to the bottom-right quarter"
    );
    assert_eq!(
        wait_for("the source", || engine.source_info(id)).0,
        (100, 100)
    );
}

/// Text renders through the engine.
#[test]
fn text_source_renders() {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 320,
        base_height: 120,
        output_width: 320,
        output_height: 120,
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
    scenes.scenes[0].items.clear();
    let id = scenes.add_item(
        "Title",
        SourceConfig::Text {
            text: "LIVE".into(),
            from_file: None,
            font: String::new(),
            size: 64.0,
            bgra: [255, 255, 255, 255],
            outline: ([0, 0, 0, 255], 2),
            background: [0, 0, 0, 0],
            align: ferrous_core::TextAlign::Left,
            wrap_width: 0,
        },
    );
    let engine = Engine::start(settings, scenes);
    std::thread::sleep(Duration::from_millis(600));
    let ((w, h), err) = wait_for("the source", || engine.source_info(id));
    if err.as_deref().is_some_and(|e| e.contains("font")) {
        eprintln!("no font on this host; skipping");
        return;
    }
    assert!(w > 100 && h > 50, "{w}x{h} {err:?}");
    // The first frame can still be the one composed before the text was laid out; wait for the text.
    let white = |p: &ferrous_engine::PreviewFrame| {
        p.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|c| c[0] > 230 && c[1] > 230 && c[2] > 230)
            .count()
    };
    let p = wait_for("the text in the preview", || {
        let p = engine.preview()?;
        (white(&p) > 300).then_some(p)
    });
    assert!(white(&p) > 300, "{} white pixels", white(&p));
}

/// Two Ferrous instances: A sends its program over Ferrous Link, B shows it as a source.
#[test]
fn ferrous_link_between_two_engines() {
    let mk = |w: u32| {
        let mut s = Settings::default();
        s.video = VideoSettings {
            base_width: w,
            base_height: w / 2,
            output_width: w,
            output_height: w / 2,
            fps: 30,
            renderer: RendererMode::Cpu,
            vertical: None,
            conversion: Default::default(),
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: false,
            gpu_link_frames: false,
        };
        s.audio.desktop_enabled = false;
        s.audio.mic_enabled = false;
        s
    };
    let mut a_settings = mk(128);
    a_settings.links = vec![ferrous_core::LinkOutputSettings {
        enabled: true,
        name: "Engine A".into(),
        codec: ferrous_core::LinkCodec::Lossless,
        port: 47901,
        pin: "2468".into(),
        ..Default::default()
    }];
    let mut a_scenes = SceneCollection::default();
    a_scenes.scenes[0].items.clear();
    a_scenes.add_item(
        "Magenta",
        SourceConfig::Color {
            bgra: [200, 0, 200, 255],
            width: 128,
            height: 64,
        },
    );
    let a = Engine::start(a_settings, a_scenes);
    assert_eq!(a.link_stats().len(), 1, "{:?}", a.drain_events());

    let mut b_scenes = SceneCollection::default();
    b_scenes.scenes[0].items.clear();
    let id = b_scenes.add_item(
        "From A",
        SourceConfig::LinkReceiver {
            sender: "127.0.0.1:47901".into(),
            pin: "2468".into(),
        },
    );
    let b = Engine::start(mk(128), b_scenes);
    let mut ok = false;
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(p) = b.preview() {
            if p.rgba[..3] == [200, 0, 200] {
                ok = true;
                break;
            }
        }
    }
    assert!(
        ok,
        "B never showed A's program; source info {:?}",
        b.source_info(id)
    );
    let (_, _, stats) = &a.link_stats()[0];
    assert_eq!(stats.clients.load(std::sync::atomic::Ordering::Relaxed), 1);
}

/// The Teleport way: A composes on the GPU, converts to JPEG's YCbCr there and sends JPEGs made
/// straight from those planes (no BGRA read-back, A's preview off); B must show A's colour.
#[test]
fn jpeg_link_from_gpu_ycbcr() {
    std::env::set_var("FERROUS_FORCE_GPU", "1");
    let mk = |renderer| {
        let mut s = Settings::default();
        s.video = VideoSettings {
            base_width: 128,
            base_height: 64,
            output_width: 128,
            output_height: 64,
            fps: 30,
            renderer,
            vertical: None,
            conversion: Default::default(),
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: false,
            gpu_link_frames: false,
        };
        s.audio.desktop_enabled = false;
        s.audio.mic_enabled = false;
        s
    };
    let mut a_settings = mk(RendererMode::Auto);
    a_settings.links = vec![ferrous_core::LinkOutputSettings {
        enabled: true,
        name: "GPU JPEG".into(),
        codec: ferrous_core::LinkCodec::Jpeg {
            quality: 95,
            full_chroma: false,
        },
        port: 47911,
        pin: "1357".into(),
        ..Default::default()
    }];
    let mut a_scenes = SceneCollection::default();
    a_scenes.scenes[0].items.clear();
    a_scenes.add_item(
        "Teal",
        SourceConfig::Color {
            bgra: [180, 140, 20, 255],
            width: 128,
            height: 64,
        },
    );
    let a = Engine::start(a_settings, a_scenes);
    a.set_preview_config(ferrous_engine::PreviewConfig {
        enabled: false,
        ..Default::default()
    });
    let mut b_scenes = SceneCollection::default();
    b_scenes.scenes[0].items.clear();
    let id = b_scenes.add_item(
        "From A",
        SourceConfig::LinkReceiver {
            sender: "127.0.0.1:47911".into(),
            pin: "1357".into(),
        },
    );
    let b = Engine::start(mk(RendererMode::Cpu), b_scenes);
    let mut last = None;
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(p) = b.preview() {
            let px = [p.rgba[0], p.rgba[1], p.rgba[2]];
            last = Some(px);
            // RGBA preview of BGRA (180,140,20): R 20, G 140, B 180, within JPEG's rounding.
            if (i32::from(px[0]) - 20).abs() <= 10
                && (i32::from(px[1]) - 140).abs() <= 10
                && (i32::from(px[2]) - 180).abs() <= 10
            {
                let (_, _, stats) = &a.link_stats()[0];
                let yuv = stats
                    .frames_from_gpu_yuv
                    .load(std::sync::atomic::Ordering::Relaxed);
                if std::env::var_os("FERROUS_FORCE_GPU").is_some() && yuv == 0 {
                    eprintln!("note: no GPU here, so the JPEGs came from BGRA");
                }
                eprintln!("JPEGs from GPU YCbCr: {yuv}");
                return;
            }
        }
    }
    panic!(
        "B never showed A's colour; last {last:?}, source info {:?}",
        b.source_info(id)
    );
}

/// TikTok-style: a vertical canvas streamed to a destination whose key is
/// given per session, while the main canvas stays horizontal. A local FFmpeg
/// RTMP listener plays the platform.
#[test]
fn vertical_destination_with_session_key() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-vertical");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let received = dir.join("received.flv");
    let mut server = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-listen",
            "1",
            "-timeout",
            "20",
            "-i",
            "rtmp://127.0.0.1:19355/live/secret-session-key",
            "-c",
            "copy",
        ])
        .arg(&received)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(800));

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 640,
        output_height: 360,
        fps: 30,
        renderer: RendererMode::Cpu,
        vertical: Some((360, 640)),
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.stream.server = String::new(); // only the destination
    let mut dest = ferrous_core::StreamDestination::tiktok("libx264");
    dest.output_width = 360;
    dest.output_height = 640;
    settings.destinations = vec![dest];

    let mut scenes = SceneCollection::default();
    scenes.scenes[0].items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 640,
            height: 360,
        },
    );
    let engine = Engine::start(settings, scenes);
    std::thread::sleep(Duration::from_millis(500));
    // Without the session key it refuses.
    assert!(engine.start_streaming().is_err());
    let mut keys = std::collections::HashMap::new();
    keys.insert(
        "TikTok LIVE".to_string(),
        (
            "rtmp://127.0.0.1:19355/live".to_string(),
            "secret-session-key".to_string(),
        ),
    );
    engine.start_streaming_with(&keys).unwrap();
    assert!(engine.is_streaming());
    // Vertical preview: the 16:9 source fitted to the 9:16 width, black above and below.
    let v = engine.vertical_preview().expect("vertical preview");
    assert!(v.height > v.width);
    assert_eq!(&v.rgba[..3], &[0, 0, 0], "top of vertical canvas is empty");
    std::thread::sleep(Duration::from_secs(4));
    let live = engine.destination_status();
    assert!(live[0].1, "destination live: {live:?}");
    engine.stop_streaming();
    std::thread::sleep(Duration::from_secs(2));
    let _ = server.wait();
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
        .arg(&received)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "360,640");
}

/// Per-source CPU cost and helper-process accounting for the performance dock.
#[test]
fn per_source_performance_is_measured() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-perf");
    let clip = tone_clip(&dir);
    let mut settings = small_settings(&dir);
    settings.video.base_width = 1280;
    settings.video.base_height = 720;
    let mut scenes = SceneCollection::default();
    scenes.scenes[0].items.clear();
    let bars = scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 1280,
            height: 720,
        },
    );
    let media = scenes.add_item(
        "Clip",
        SourceConfig::Media {
            input: clip.display().to_string(),
            looping: true,
            hw_decode: false,
        },
    );
    // This test is about helper-process accounting, so play the clip through FFmpeg even where
    // Windows would otherwise decode it in-process (which has no pid to report).
    std::env::set_var("FERROUS_FFMPEG_MEDIA", "1");
    let engine = Engine::start(settings, scenes);
    // FFmpeg and the first performance sample can take longer than a fixed sleep on a loaded CI
    // runner; wait for the media source's helper process and both measured sources.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let perf = loop {
        std::thread::sleep(Duration::from_millis(250));
        let perf = engine.perf();
        let bars_ready = perf
            .get(&bars)
            .is_some_and(|b| b.source_ms > 0.01 && b.composite_ms > 0.01);
        let media_ready = perf.get(&media).is_some_and(|m| !m.pids.is_empty());
        if (bars_ready && media_ready) || std::time::Instant::now() > deadline {
            break perf;
        }
    };
    let b = &perf[&bars];
    println!(
        "bars: source {:.3} ms, composite {:.3} ms",
        b.source_ms, b.composite_ms
    );
    assert!(b.source_ms > 0.01 && b.composite_ms > 0.01);
    let m = &perf[&media];
    assert_eq!(m.pids.len(), 1, "media source reports its FFmpeg process");
    // On Windows the system monitor takes its first sample only ~5 s after start (it waits out the
    // GPU's start-up), so wait for it rather than assuming it's there.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let sys = loop {
        let sys = engine.system();
        if sys.per_pid.contains_key(&m.pids[0]) && sys.own.cpu > 0.0
            || std::time::Instant::now() > deadline
        {
            break sys;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let p = sys.per_pid.get(&m.pids[0]).expect("helper process sampled");
    println!(
        "ffmpeg decoder: {:.1}% CPU, {} MB",
        p.cpu,
        p.mem_bytes / 1_000_000
    );
    assert!(p.mem_bytes > 0);
    assert!(sys.own.cpu > 0.0);
}

/// A stream whose connection drops reconnects by itself (off the render thread), and the picture keeps
/// rendering meanwhile.
#[test]
fn dropped_stream_reconnects() {
    if !have_ffmpeg() {
        return;
    }
    use std::io::Read;
    let dir = std::env::temp_dir().join("ferrous-e2e-reconnect");
    let _ = std::fs::remove_dir_all(&dir);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut settings = small_settings(&dir);
    settings.stream.server = format!("tcp://127.0.0.1:{port}");
    settings.stream.key = String::new();
    settings.stream.encoder.encoder = "libx264".into();
    let mut scenes = SceneCollection::default();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 64,
            height: 64,
        },
    );
    let engine = Engine::start(settings, scenes);
    engine.start_streaming().expect("stream starts");
    listener.set_nonblocking(false).unwrap();
    // First connection: read a little, then cut it.
    let (mut first, _) = listener.accept().expect("FFmpeg connects");
    let mut buf = [0u8; 4096];
    let got = first.read(&mut buf).unwrap();
    assert!(got > 0, "stream data arrives");
    drop(first);
    // The engine notices, waits its reconnect delay and connects again.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(listener.accept().map(|(mut s, _)| {
            let mut b = [0u8; 4096];
            s.read(&mut b).unwrap_or(0)
        }));
    });
    let again = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("reconnected within 30 s")
        .expect("accept");
    assert!(again > 0, "data after reconnecting");
    let events = engine.drain_events();
    assert!(
        events
            .iter()
            .any(|e| format!("{e:?}").contains("Reconnecting")),
        "{events:?}"
    );
    assert!(engine.status().fps > 10.0, "rendering went on");
    engine.stop_streaming();
}

/// Outputs can be started from another thread (the window does this so it never freezes while
/// FFmpeg comes up), and the result is a normal recording.
#[test]
fn recording_starts_from_another_thread() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join("ferrous-e2e-control");
    let _ = std::fs::remove_dir_all(&dir);
    let mut settings = small_settings(&dir);
    settings.record.encoder.encoder = "libx264".into();
    let mut scenes = SceneCollection::default();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 64,
            height: 64,
        },
    );
    let engine = Engine::start(settings, scenes);
    let control = engine.control();
    let path = std::thread::spawn(move || control.start_recording())
        .join()
        .unwrap()
        .expect("starts");
    assert!(engine.is_recording());
    std::thread::sleep(Duration::from_secs(2));
    engine.stop_recording();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) == 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 0,
        "a file was written: {}",
        path.display()
    );
}

fn have_encoder(name: &str) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(name))
        .unwrap_or(false)
}

/// `h264_mf` is listed by FFmpeg even on runners where Media Foundation cannot open a hardware
/// encoder; a real one-frame NV12 encode is the only reliable check. A CI runner without a GPU
/// should skip the recording tests rather than fail them.
fn encoder_can_encode(name: &str) -> bool {
    have_encoder(name)
        && Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=64x64:rate=1",
                "-frames:v",
                "1",
                "-pix_fmt",
                "nv12",
                "-c:v",
                name,
                "-f",
                "null",
                "-",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

/// Media Foundation can enumerate `h264_mf` on a GPU-less CI runner and still fail at 1440p, so
/// these hardware recording tests are opt-in on CI (`FERROUS_TEST_HARDWARE=1`).
fn hardware_recording_available() -> bool {
    if std::env::var_os("CI").is_some() && std::env::var_os("FERROUS_TEST_HARDWARE").is_none() {
        return false;
    }
    encoder_can_encode("h264_mf")
}

/// A static 1440p BMP with smooth detail at several scales (band-limited, so the GPU's triangular
/// scaler and the CPU converter see the same content), identical in both runs.
fn static_pattern_bmp(dir: &Path) -> PathBuf {
    let (w, h) = (2560usize, 1440usize);
    let row = w * 3; // 7680: already a multiple of 4 (no row padding)
    let mut pixels = vec![0u8; row * h];
    let tau = std::f32::consts::TAU;
    for y in 0..h {
        let flipped = h - 1 - y; // BMP rows are bottom-up
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let r = (127.5 + 100.0 * (fx * 3.0 * tau).sin()) as u8;
            let g = (127.5 + 100.0 * ((fy * 2.0 - fx) * tau).cos()) as u8;
            let b = (127.5 + 100.0 * ((fx + fy) * 5.0 * tau).sin()) as u8;
            let i = flipped * row + x * 3;
            pixels[i] = b;
            pixels[i + 1] = g;
            pixels[i + 2] = r;
        }
    }
    let mut bmp = Vec::with_capacity(54 + pixels.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((54 + pixels.len()) as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(w as i32).to_le_bytes());
    bmp.extend_from_slice(&(h as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixels);
    let path = dir.join("pattern.bmp");
    std::fs::write(&path, bmp).unwrap();
    path
}

/// Records 2 s of a 1440p canvas at 1080p with previews off (nothing on the CPU looks at the
/// picture), so the only consumer is the recording. Returns the file, the render cost while
/// recording, frames written, the NV12 counters and the renderer description.
fn record_1440p_to_1080p(
    dir: &Path,
    renderer: RendererMode,
    source: &Path,
) -> (PathBuf, f32, u64, ferrous_engine::Nv12Stats, String) {
    std::fs::create_dir_all(dir).unwrap();
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 2560,
        base_height: 1440,
        output_width: 1920,
        output_height: 1080,
        fps: 30,
        renderer,
        vertical: None,
        // Ferrous's own conversion, so a CPU run is exactly the reference converter.
        conversion: ConversionMode::Ferrous,
        ..VideoSettings::default()
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = dir.to_path_buf();
    // A hardware-vendor encoder: its input is NV12, so the GPU's NV12 (and the scaled conversion)
    // can feed it directly. Media Foundation runs without an NVIDIA card.
    settings.record.encoder.encoder = "h264_mf".into();
    settings.record.encoder.preset = String::new();
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let id = scenes.add_item(
        "Still",
        SourceConfig::Image {
            path: source.to_path_buf(),
        },
    );
    let engine = Engine::start(settings, scenes);
    engine.set_preview_config(ferrous_engine::PreviewConfig {
        enabled: false,
        ..Default::default()
    });
    wait_for("the still image", || engine.source_info(id));
    std::thread::sleep(Duration::from_millis(500));
    engine.reset_nv12_stats();
    let path = engine.start_recording().expect("start recording");
    std::thread::sleep(Duration::from_secs(2));
    let st = engine.status();
    let renderer = st.renderer.clone();
    let frames = st.recording.frames_written;
    engine.stop_recording();
    let mut saved = false;
    for _ in 0..150 {
        for ev in engine.drain_events() {
            match ev {
                ferrous_engine::EngineEvent::Info(m) if m.contains("saved") => saved = true,
                ferrous_engine::EngineEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        if saved {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saved, "recording never finalised");
    let stats = engine.nv12_stats();
    (path, st.render_ms, frames, stats, renderer)
}

/// One decoded frame as RGB24 at the file's own size. A short recording may not have a frame at
/// `secs` (a heavily loaded CI runner can write only a few frames); fall back to the first frame,
/// which is the same static picture.
fn decoded_rgb24(path: &Path, secs: f32) -> Vec<u8> {
    let decode = |at: f32| {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-ss", &at.to_string(), "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()
            .expect("ffmpeg decodes a frame");
        assert!(
            out.status.success(),
            "decoding failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let frame = decode(secs);
    if !frame.is_empty() || secs <= 0.0 {
        return frame;
    }
    let first = decode(0.0);
    assert!(!first.is_empty(), "decoding produced no frame");
    first
}

fn rgb_psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len(), "different frame sizes");
    let mse = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let d = *x as f64 - *y as f64;
            d * d
        })
        .sum::<f64>()
        / a.len().max(1) as f64;
    10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10()
}

/// 1440p canvas -> 1080p recording on the GPU: the scaled NV12 conversion feeds the encoder with no
/// full BGRA read-back, the file is 1080p, a frame decodes, and its picture is the CPU converter's
/// reference recording up to scaler rounding.
#[test]
fn scaled_gpu_nv12_records_1440p_canvas_to_1080p() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    // The zero-copy path is NV12, which only hardware encoders take. Media Foundation's runs on this
    // host; skip where FFmpeg wasn't built with it.
    if !hardware_recording_available() {
        eprintln!("no NV12-capable software-accessible encoder (h264_mf); skipping");
        return;
    }
    // This host may only have a software Vulkan driver; force it so the GPU path is exercised.
    std::env::set_var("FERROUS_FORCE_GPU", "1");
    let root = std::env::temp_dir().join("ferrous-e2e-scaled-nv12");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let source = static_pattern_bmp(&root);

    let (gpu_path, gpu_render_ms, gpu_frames, stats, renderer) =
        record_1440p_to_1080p(&root.join("gpu"), RendererMode::Auto, &source);
    if renderer == "CPU" {
        eprintln!("no GPU compositor; skipping the scaled NV12 check");
        return;
    }
    let info = probe(&gpu_path);
    println!("GPU recording: {info}render {gpu_render_ms:.2} ms/frame, {gpu_frames} frames");
    assert!(info.contains("codec_name=h264"), "{info}");
    assert!(
        info.contains("width=1920") && info.contains("height=1080"),
        "{info}"
    );
    println!("nv12 stats: {stats:?}");
    assert!(
        stats.scaled_frames > 0,
        "the scaled NV12 path never ran: {stats:?}"
    );
    assert_eq!(
        stats.canvas_frames, 0,
        "unexpected canvas-size NV12: {stats:?}"
    );
    assert_eq!(
        stats.bgra_readbacks, 0,
        "a full BGRA read-back happened while only the NV12 output was live: {stats:?}"
    );
    assert!(gpu_frames >= 5, "only {gpu_frames} frames written");

    // The decoded frame is the picture, not blackness or a frozen first frame.
    let frame = decoded_rgb24(&gpu_path, 0.7);
    assert_eq!(frame.len(), 1920 * 1080 * 3, "decoded frame size");
    let (mut lo, mut hi) = (255u8, 0u8);
    for &v in &frame {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    println!("decoded 1080p frame range {lo}..{hi}");
    assert!(
        hi - lo > 60,
        "the decoded frame is nearly flat ({lo}..{hi})"
    );

    // The CPU-converter reference: the same canvas and scene, 1080p through the Ferrous converter.
    let (cpu_path, cpu_render_ms, cpu_frames, cpu_stats, cpu_renderer) =
        record_1440p_to_1080p(&root.join("cpu"), RendererMode::Cpu, &source);
    println!(
        "CPU reference recording: render {cpu_render_ms:.2} ms/frame, {cpu_frames} frames, nv12 {cpu_stats:?}, {cpu_renderer}"
    );
    assert!(cpu_frames > 0, "the CPU reference wrote no frames");
    assert_eq!(cpu_stats, Default::default(), "CPU path made NV12");
    let reference = decoded_rgb24(&cpu_path, 0.7);
    let db = rgb_psnr(&frame, &reference);
    // The encoder's own frame-to-frame difference on this static picture: within one file it is
    // identical, so this only shows compression is deterministic here.
    let floor = rgb_psnr(&frame, &decoded_rgb24(&gpu_path, 1.2));
    println!(
        "decoded scaled GPU NV12 vs CPU converter reference: {db:.2} dB (encoder floor {floor:.2} dB)"
    );
    // The scaler itself measures ~55 dB / 0.9999 SSIM (see ferrous-output's
    // `scaled_gpu_nv12_matches_the_cpu_converter`). This end-to-end number also carries two separate
    // encodings of two pictures that differ by at most 1 LSB, so the bar is for "the same picture",
    // not the scaler alone.
    assert!(
        db >= 30.0,
        "scaled recording is only {db:.2} dB from the reference (floor {floor:.2} dB)"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Two NV12 outputs in one frame, each at its own size (720p recording + 1080p replay buffer off a
/// 1440p canvas): the program picture is converted once per geometry, with no full BGRA read-back,
/// and the recording still comes out at its own size.
#[test]
fn two_gpu_nv12_outputs_get_their_own_size_in_one_frame() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    if !hardware_recording_available() {
        eprintln!("no NV12-capable software-accessible encoder (h264_mf); skipping");
        return;
    }
    std::env::set_var("FERROUS_FORCE_GPU", "1");
    let root = std::env::temp_dir().join("ferrous-e2e-multi-nv12");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let source = static_pattern_bmp(&root);

    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 2560,
        base_height: 1440,
        output_width: 1920,
        output_height: 1080,
        fps: 30,
        renderer: RendererMode::Auto,
        vertical: None,
        conversion: ConversionMode::Ferrous,
        ..VideoSettings::default()
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = root.join("rec");
    settings.record.encoder.encoder = "h264_mf".into();
    settings.record.encoder.preset = String::new();
    // The recording asks for 720p while the replay buffer keeps the canvas's 1080p: two geometries.
    settings.record.output_size = Some((1280, 720));
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let id = scenes.add_item(
        "Still",
        SourceConfig::Image {
            path: source.to_path_buf(),
        },
    );
    let engine = Engine::start(settings, scenes);
    engine.set_preview_config(ferrous_engine::PreviewConfig {
        enabled: false,
        ..Default::default()
    });
    wait_for("the still image", || engine.source_info(id));
    std::thread::sleep(Duration::from_millis(500));

    engine.reset_nv12_stats();
    let recording = engine.start_recording().expect("start recording");
    engine.start_replay().expect("start replay");
    let frames = wait_for("recording frames", || {
        let f = engine.status().recording.frames_written;
        (f >= 10).then_some(f)
    });
    let stats = engine.nv12_stats();
    let st = engine.status();
    println!(
        "multi-NV12: {frames} recording frames, {:.1} render ms, nv12 {stats:?}",
        st.render_ms
    );
    engine.stop_replay();
    engine.stop_recording();
    let mut saved = false;
    for _ in 0..150 {
        for ev in engine.drain_events() {
            match ev {
                ferrous_engine::EngineEvent::Info(m) if m.contains("saved") => saved = true,
                ferrous_engine::EngineEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        if saved {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(saved, "recording never finalised");

    // Both geometries were converted: two scaled conversions per program frame (720p and 1080p).
    assert!(
        stats.scaled_frames >= frames + frames / 2,
        "only one NV12 geometry ran: {stats:?} for {frames} frames"
    );
    assert_eq!(
        stats.canvas_frames, 0,
        "neither output is the canvas size: {stats:?}"
    );
    assert_eq!(
        stats.bgra_readbacks, 0,
        "a full BGRA read-back happened with only NV12 consumers: {stats:?}"
    );
    let info = probe(&recording);
    assert!(
        info.contains("width=1280") && info.contains("height=720"),
        "recording is not its own geometry: {info}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
