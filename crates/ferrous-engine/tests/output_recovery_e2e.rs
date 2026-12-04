//! M3 acceptance: record/replay survive a failure, roll a new segment, never clobber a file, and
//! stop once for failures a retry cannot fix.
//!
//! These tests drive the real engine and the real FFmpeg child; the failure is a real process
//! termination (`taskkill`), not a mocked output. That is the closest this machine gets to the
//! device-lost/encoder-crash class without pulling a GPU out mid-recording.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use ferrous_core::{
    RecordingFormat, RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings,
};
use ferrous_engine::{Engine, EngineEvent};

fn have_ffmpeg() -> bool {
    Command::new("ffprobe").arg("-version").output().is_ok()
        && Command::new("ffmpeg").arg("-version").output().is_ok()
}

fn small_settings(dir: &Path) -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer: RendererMode::Cpu,
        vertical: None,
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

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Terminates an output's FFmpeg process the way an encoder crash/device loss would: no graceful
/// finalise. That leaves the failed segment exactly as it was and makes the engine's supervisor
/// see a dead output.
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

fn probe_json(path: &Path, entries: &str) -> String {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-show_entries",
            entries,
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .expect("ffprobe");
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn duration_secs(path: &Path) -> f32 {
    probe_json(path, "format=duration")
        .lines()
        .find_map(|l| l.strip_prefix("duration="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

fn video_frames(path: &Path) -> u64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .expect("ffprobe");
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("nb_read_frames="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Failure then success: the failed file keeps its exact bytes, the restart writes a new, valid
/// segment, the event names its real path, and the 1 s → 2 s backoff is actually waited out.
#[cfg(windows)]
#[test]
fn recording_recovers_into_a_new_segment_without_clobbering_the_failed_one() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::start(small_settings(&dir), scenes());
    wait_for("the first frame", || engine.preview());

    let first = engine.start_recording().expect("start recording");
    std::thread::sleep(Duration::from_millis(2500));

    // First failure: one process death. The engine must notice, announce the class and retry after
    // one second.
    kill_output(&engine, "Recording encoder");
    let noticed = Instant::now();
    wait_for("the recording to enter recovery", || {
        let st = engine.status();
        (st.recording.reconnecting && !st.recording.active).then_some(())
    });
    // Keep the events from the recovery window so the assertions below can use them (draining only
    // in the later check would lose an event the channel already dropped).
    let mut events = Vec::new();
    let recovered = wait_for("the recovered segment", || {
        events.extend(engine.drain_events());
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != first && st.recording.active).then_some(path)
    });
    let waited = noticed.elapsed();
    assert!(
        waited >= Duration::from_millis(700),
        "the first recovery waited only {waited:?}; the 1 s backoff was not exercised"
    );
    // The failed file was written as it went (`-flush_packets 1`), so there is something to keep.
    let failed_bytes = std::fs::read(&first).expect("the failed file still exists");
    assert!(
        !failed_bytes.is_empty(),
        "the failed segment had no flushed packets to preserve"
    );
    assert_eq!(
        recovered.file_name().unwrap().to_string_lossy(),
        first
            .file_name()
            .unwrap()
            .to_string_lossy()
            .replace(".mkv", " (recovered).mkv"),
        "predictable recovered name"
    );

    // The status carries the real path, and the event names it too.
    let announced = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::Info(m) if m.contains("Recording recovered") => Some(m.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("a recovered event; events: {events:#?}"));
    assert!(
        announced.contains(&recovered.display().to_string()),
        "the event must name the real path: {announced}"
    );
    assert!(
        announced.contains("unknown")
            || announced.contains("device")
            || announced.contains("encoder"),
        "the event carries the failure class: {announced}"
    );

    // Second failure of the *recovered* output: the attempt count keeps climbing, so this wait is
    // the 2 s step, and the new segment is the second recovered name.
    std::thread::sleep(Duration::from_secs(1));
    kill_output(&engine, "Recording encoder");
    let noticed_second = Instant::now();
    wait_for("the recording to enter recovery again", || {
        events.extend(engine.drain_events());
        let st = engine.status();
        (st.recording.reconnecting && !st.recording.active).then_some(())
    });
    let recovered_two = wait_for("the second recovered segment", || {
        events.extend(engine.drain_events());
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != recovered && st.recording.active).then_some(path)
    });
    let waited_two = noticed_second.elapsed();
    assert!(
        waited_two >= Duration::from_millis(1700),
        "the second recovery waited only {waited_two:?}; the 2 s backoff was not exercised"
    );
    println!(
        "recovery waits: {waited:?} for attempt 1 (1 s step), {waited_two:?} for attempt 2 (2 s step)"
    );
    assert!(
        recovered_two
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("(recovered 2).mkv"),
        "second recovery name: {}",
        recovered_two.display()
    );

    std::thread::sleep(Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(200));
    engine.stop_recording();
    wait_for("the saved event", || {
        (engine
            .drain_events()
            .iter()
            .any(|e| format!("{e:?}").contains("Recording saved")))
        .then_some(())
    });

    // Never clobbered: byte for byte what it was when the engine took the failure.
    let after = std::fs::read(&first).expect("the failed file survived the recovery");
    assert_eq!(after, failed_bytes, "the failed segment was modified");

    // Each recovered segment holds real video. The first one was itself hard-killed, so its
    // container was not finalised (no cues) and ffprobe cannot parse it; the point is that its
    // bytes were written and preserved. The second was stopped gracefully and must be playable.
    let first_recovered_len = std::fs::metadata(&recovered).unwrap().len();
    println!("{}: {first_recovered_len} bytes", recovered.display());
    assert!(
        first_recovered_len > 0,
        "the first recovered segment holds no data"
    );
    let frames = video_frames(&recovered_two);
    let duration = duration_secs(&recovered_two);
    println!(
        "{}: {frames} frames, {duration:.2} s",
        recovered_two.display()
    );
    assert!(
        frames > 0,
        "the second recovered segment has no video frames"
    );
    assert!(
        duration > 0.3,
        "the second recovered segment is {duration:.2} s"
    );
    // Regression guard: exactly the original, two recovered files and nothing else.
    let mkv = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "mkv"))
        .count();
    assert_eq!(
        mkv, 3,
        "a normal + two recovered segments means three files"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A non-recoverable failure (a codec that does not exist) stops once with the classified reason
/// and never schedules a retry.
#[cfg(windows)]
#[test]
fn non_recoverable_record_failure_stops_once() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir);
    settings.record.encoder.encoder = "definitely_not_a_real_encoder".into();
    let engine = Engine::start(settings, scenes());
    wait_for("the first frame", || engine.preview());
    engine
        .start_recording()
        .expect("FFmpeg starts, then rejects it");

    let mut errors = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for e in engine.drain_events() {
            if let EngineEvent::Error(m) = &e {
                if m.contains("Recording") {
                    errors.push(m.clone());
                }
            }
        }
        if !errors.is_empty() || Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Give a retry storm time to happen if the policy were wrong.
    std::thread::sleep(Duration::from_secs(4));
    for e in engine.drain_events() {
        if let EngineEvent::Error(m) = &e {
            if m.contains("Recording") {
                errors.push(m.clone());
            }
        }
    }
    assert_eq!(errors.len(), 1, "expected one stop event, got {errors:?}");
    assert!(
        errors[0].contains("encoder") && errors[0].contains("not restarting"),
        "the classified reason must reach the event: {}",
        errors[0]
    );
    assert!(!engine.is_recording(), "it must not be left trying");
    assert!(
        engine.output_pids().is_empty(),
        "no encoder process may be left behind: {:?}",
        engine.output_pids()
    );
    let files = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.ends_with(".mkv") && name.contains("recovered")
        })
        .count();
    assert_eq!(
        files, 0,
        "a non-recoverable failure must not roll a new segment"
    );
    let _ = engine.stop_recording();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A replay buffer failure clears the ring and starts a new one; saving afterwards serves the new
/// buffer, and the restart is announced with its class.
#[cfg(windows)]
#[test]
fn replay_restarts_from_a_clean_ring_after_a_failure() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir);
    settings.replay.seconds = 4;
    let engine = Engine::start(settings, scenes());
    wait_for("the first frame", || engine.preview());
    engine.start_replay().expect("start replay");
    std::thread::sleep(Duration::from_secs(3));

    kill_output(&engine, "Replay buffer encoder");
    let mut stopped = false;
    let mut restarted = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for e in engine.drain_events() {
            match &e {
                EngineEvent::Error(m) if m.contains("Replay buffer stopped") => {
                    stopped = true;
                    println!("{m}");
                }
                EngineEvent::Info(m) if m.contains("Replay buffer restarted") => {
                    restarted = Some(m.clone());
                }
                _ => {}
            }
        }
        if stopped && restarted.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(stopped, "the failure was announced");
    let restarted = restarted.expect("the restart was announced");
    assert!(
        restarted.contains("unknown")
            || restarted.contains("device")
            || restarted.contains("encoder"),
        "the restart event carries the class: {restarted}"
    );

    // The new ring fills; saving it must produce a playable clip from the restart onward.
    std::thread::sleep(Duration::from_secs(5));
    let path = engine.save_replay().expect("save the new buffer");
    wait_for("the replay save", || {
        (engine
            .drain_events()
            .iter()
            .any(|e| format!("{e:?}").contains("Replay saved")))
        .then_some(())
    });
    let frames = video_frames(&path);
    let duration = duration_secs(&path);
    println!("recovered replay: {frames} frames, {duration:.2} s");
    assert!(frames > 0, "the new buffer served no frames");
    assert!(duration > 0.3, "the new buffer clip is {duration:.2} s");
    engine.stop_replay();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The restarted output asks for an IDR before its first new packet. Without a GPU this asserts
/// the wiring that carries the request: `Output::request_keyframe` forwards to the installed
/// encoder control, and that control is the NVENC session's `force_keyframe` handle from
/// `Consumer::keyframe_handle` (asserted in `ferrous-nvenc`'s share tests). The ignored hardware
/// test below is the real encoder run.
#[test]
fn output_forwards_an_idr_request_to_the_encoder_control() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let dir = std::env::temp_dir().join(format!("ferrous-m3-idr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The muxer only has to be alive to accept the control call; no video packets are needed.
    let cfg = ferrous_output::OutputConfig {
        ffmpeg: "ffmpeg".into(),
        target: ferrous_output::Target::File {
            path: dir.join("idr.mkv"),
            format: RecordingFormat::Mkv,
        },
        video: settings_video(),
        encoder: ferrous_core::EncoderSettings {
            encoder: "libx264".into(),
            ..ferrous_core::EncoderSettings::recording_default()
        },
        audio_codec: ferrous_core::AudioCodec::Aac,
        audio_bitrate_kbps: 128,
        audio_tracks: vec![],
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (out, _sink) = ferrous_output::Output::start_encoded_with_keyframe(
        cfg,
        vec![rx],
        "h264",
        Some(Arc::new(move || {
            h.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("encoded output starts");
    // Silence so the muxer's audio input connects; no video packets are needed for the request.
    for _ in 0..8 {
        let _ = tx.send(Arc::new(vec![0f32; 480 * 2]));
    }
    assert_eq!(
        out.request_keyframe(),
        ferrous_output::KeyframeOutcome::Requested
    );
    assert_eq!(hits.load(Ordering::Relaxed), 1, "the encoder was asked");
    assert_eq!(out.stats.keyframes_forwarded(), 1);
    let _ = out.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

fn settings_video() -> VideoSettings {
    VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer: RendererMode::Cpu,
        ..Default::default()
    }
}
