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

/// The end of the last packet on any stream: what the join's concat list uses. A hard-killed
/// Matroska segment has no cues and may declare no (or a wrong) container duration, so this is the
/// only duration that can be checked against the joined file's packets.
fn measured_duration_secs(path: &Path) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "packet=pts_time,duration_time",
            "-of",
            "csv=p=0",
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
        .filter_map(|line| {
            let mut fields = line.split(',');
            let pts: f64 = fields.next()?.trim().parse().ok()?;
            let duration: f64 = fields
                .next()
                .and_then(|d| d.trim().parse().ok())
                .unwrap_or(0.0);
            Some(pts + duration)
        })
        .fold(0.0, f64::max)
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
        vec![rx.into()],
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

/// A recovery must bring the vertical companion back **with** the main segment. A main that
/// silently keeps going while the 9:16 twin stops is the worst outcome: the user sees one file
/// continue and only finds out later that the companion ended. Both are asserted live again under
/// the recovered names, and both are finalised with real video.
#[cfg(windows)]
#[test]
fn a_record_recovery_restarts_the_vertical_companion_too() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-vertical-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir);
    settings.output = OutputMode::Both;
    settings.record.vertical_too = true;
    settings.video.vertical = Some((180, 320));
    let engine = Engine::start(settings, scenes());
    wait_for("the first frame", || engine.preview());

    let first = engine.start_recording().expect("start recording");
    let first_vertical = wait_for("the vertical companion", || {
        let st = engine.status();
        st.recording_vertical_path.clone().filter(|p| p.exists())
    });
    wait_for("both encoders", || {
        let p = engine.output_pids();
        (p.iter().any(|(n, _)| n == "Recording encoder")
            && p.iter().any(|(n, _)| n == "Vertical recording encoder"))
        .then_some(())
    });
    std::thread::sleep(Duration::from_millis(2500));
    let first_vertical_bytes = std::fs::metadata(&first_vertical).unwrap().len();
    assert!(first_vertical_bytes > 0, "the companion wrote nothing");

    // Both files have to hold pictures before one of them is cut off, or there is nothing to join.
    // A fixed wait was not always enough on a busy machine.
    for path in [&first, &first_vertical] {
        wait_for("pictures on disk", || {
            let out = Command::new("ffprobe")
                .args(["-v", "error", "-select_streams", "v", "-show_entries"])
                .args(["packet=size", "-of", "csv=p=0"])
                .arg(path)
                .output()
                .ok()?;
            (out.stdout.iter().filter(|b| **b == b'\n').count() > 10).then_some(())
        });
    }

    // The main encoder dies (the muxer's feed is gone: the same shape as a device loss).
    let killed = kill_output(&engine, "Recording encoder");

    let recovered = wait_for("the recovered main segment", || {
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != first && st.recording.active).then_some(path)
    });
    // The companion is back too, named after the recovered main, with its own process.
    let recovered_vertical = wait_for("the recovered vertical companion", || {
        let st = engine.status();
        let v = st.recording_vertical_path.clone()?;
        (v != first_vertical && st.recording_vertical.active).then_some(v)
    });
    assert_eq!(
        recovered_vertical,
        ferrous_output::vertical_recording_path(&recovered),
        "the companion is named after the recovered main segment"
    );
    let pids = wait_for("two live encoders after the recovery", || {
        let p = engine.output_pids();
        let rec = p.iter().filter(|(n, _)| n == "Recording encoder").count();
        let vert = p
            .iter()
            .filter(|(n, _)| n == "Vertical recording encoder")
            .count();
        (rec == 1 && vert == 1).then_some(p)
    });
    assert!(
        pids.iter()
            .any(|(n, pid)| n == "Recording encoder" && *pid != killed),
        "the main encoder was restarted: {pids:?}"
    );
    assert!(
        recovered
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("(recovered)"),
        "main name: {}",
        recovered.display()
    );
    assert!(
        recovered_vertical
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("(recovered)-vertical"),
        "companion name: {}",
        recovered_vertical.display()
    );

    std::thread::sleep(Duration::from_secs(2));
    let mut events = Vec::new();
    engine.stop_recording();
    // Every step is named, and a timeout says which ones never arrived and what did: the join
    // reading the companion's file before its own FFmpeg had closed it (fixed by
    // `await_vertical_finalise`) looked exactly like a hang from here, twice in CI on 2026-12-31.
    let steps = [
        "Recording saved",
        "Vertical recording saved",
        "Recording joined",
        "Vertical recording joined",
    ];
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        events.extend(engine.drain_events());
        let seen = |needle: &str| events.iter().any(|e| format!("{e:?}").contains(needle));
        if steps.iter().all(|step| seen(step)) {
            break;
        }
        if Instant::now() >= deadline {
            let missing: Vec<&str> = steps.iter().copied().filter(|s| !seen(s)).collect();
            panic!(
                "timed out waiting for both recordings to finalise and join.\n  \
                 never arrived: {missing:?}\n  the engine said: {events:#?}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for (label, path) in [("main", &recovered), ("vertical", &recovered_vertical)] {
        let frames = video_frames(path);
        let duration = duration_secs(path);
        println!("{label} recovered: {frames} frames, {duration:.2} s");
        assert!(frames > 0, "the recovered {label} file has no video");
        assert!(
            duration > 0.3,
            "the recovered {label} file is {duration:.2} s"
        );
    }
    // E12: the recovered pair is joined as a pair, not only the main file.
    let joined: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains("(joined"))
        .collect();
    assert_eq!(
        joined.len(),
        2,
        "one joined main and one joined vertical expected, got {joined:?}"
    );
    for path in &joined {
        let frames = video_frames(path);
        let duration = duration_secs(path);
        println!(
            "joined {}: {frames} frames, {duration:.2} s",
            path.display()
        );
        assert!(frames > 0, "{} has no video", path.display());
        assert!(duration > 0.3, "{} is {duration:.2} s", path.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// M3 follow-up: a recording interrupted twice is one file again on the final stop. The join runs
/// after the stop, copies with `-c copy`, keeps every frame, and leaves the three originals
/// byte-identical.
#[cfg(windows)]
#[test]
fn recovered_segments_join_into_one_file_on_stop() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-join-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(
        small_settings(&dir).record.join_recovered_segments,
        "joining recovered segments is on by default"
    );
    let engine = Engine::start(small_settings(&dir), scenes());
    wait_for("the first frame", || engine.preview());
    let base = engine.start_recording().expect("start recording");
    // The name the join will use (computed before it exists: afterwards the helper skips it).
    let joined = ferrous_output::joined_recording_path(&base);
    let mut events = Vec::new();

    // Matroska writes its first cluster at ~5 s; the hard kill must land after it so the failed
    // segment has media and is joinable.
    std::thread::sleep(Duration::from_secs(7));
    kill_output(&engine, "Recording encoder");
    let first_bytes = std::fs::read(&base).expect("the failed segment exists");
    assert!(!first_bytes.is_empty());

    let recovered = wait_for("the recovered segment", || {
        events.extend(engine.drain_events());
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != base && st.recording.active).then_some(path)
    });
    std::thread::sleep(Duration::from_secs(7));
    kill_output(&engine, "Recording encoder");
    let second_bytes = std::fs::read(&recovered).expect("the second failed segment exists");

    let recovered_two = wait_for("the second recovered segment", || {
        events.extend(engine.drain_events());
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != recovered && st.recording.active).then_some(path)
    });
    std::thread::sleep(Duration::from_secs(2));
    engine.stop_recording();
    let joined_message = wait_for("the join to finish", || {
        events.extend(engine.drain_events());
        events.iter().find_map(|e| match e {
            EngineEvent::Info(m) if m.contains("Recording joined") => Some(m.clone()),
            EngineEvent::Error(m) if m.contains("Recording join failed") => Some(m.clone()),
            _ => None,
        })
    });
    assert!(
        joined_message.contains("Recording joined"),
        "the join must complete: {joined_message}"
    );

    assert!(joined.is_file(), "{} was not written", joined.display());
    assert!(
        joined_message.contains(&joined.display().to_string()),
        "the event names the joined file: {joined_message}"
    );

    let segments = [&base, &recovered, &recovered_two];
    let frames: u64 = segments.iter().map(|p| video_frames(p)).sum();
    let duration: f64 = segments.iter().map(|p| measured_duration_secs(p)).sum();
    let joined_frames = video_frames(&joined);
    let joined_duration = measured_duration_secs(&joined);
    println!(
        "joined {joined_frames} frames / {joined_duration:.3} s from {frames} frames / \
         {duration:.3} s in {} segments",
        segments.len()
    );
    assert_eq!(
        joined_frames, frames,
        "the join must keep every video frame"
    );
    let one_frame = 1.0 / 30.0;
    assert!(
        (joined_duration - duration).abs() <= one_frame + 0.01,
        "joined {joined_duration:.3} s vs segments {duration:.3} s (more than a frame)"
    );

    // The originals are untouched, byte for byte, and still there.
    assert_eq!(std::fs::read(&base).unwrap(), first_bytes);
    assert_eq!(std::fs::read(&recovered).unwrap(), second_bytes);
    assert!(recovered_two.is_file());
    for path in segments {
        assert!(path.is_file(), "{} was removed", path.display());
    }
    let _ = engine.stop_recording();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The setting off leaves the segments as they are, with no join and no join event.
#[cfg(windows)]
#[test]
fn joining_off_leaves_the_recovered_segments_together_but_separate() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-nojoin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = small_settings(&dir);
    settings.record.join_recovered_segments = false;
    let engine = Engine::start(settings, scenes());
    wait_for("the first frame", || engine.preview());
    let base = engine.start_recording().expect("start recording");

    std::thread::sleep(Duration::from_secs(7));
    kill_output(&engine, "Recording encoder");
    let recovered = wait_for("the recovered segment", || {
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != base && st.recording.active).then_some(path)
    });
    std::thread::sleep(Duration::from_secs(2));
    engine.stop_recording();
    wait_for("the saved event", || {
        (engine
            .drain_events()
            .iter()
            .any(|e| format!("{e:?}").contains("Recording saved")))
        .then_some(())
    });
    std::thread::sleep(Duration::from_secs(2));
    let events: Vec<String> = engine
        .drain_events()
        .iter()
        .map(|e| format!("{e:?}"))
        .collect();
    assert!(
        !events
            .iter()
            .any(|e| e.contains("Joining") || e.contains("joined")),
        "the disabled setting must not announce a join: {events:?}"
    );
    let mkv: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mkv"))
        .collect();
    assert_eq!(mkv.len(), 2, "base + recovered only: {mkv:?}");
    assert!(
        !ferrous_output::joined_recording_path(&base).exists(),
        "no joined file may be produced with the setting off"
    );
    assert!(base.is_file() && recovered.is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failed segment that cannot be read (here: a hard kill before Matroska flushed its first
/// cluster) refuses the join, reports which segment and why, and leaves every original in place.
#[cfg(windows)]
#[test]
fn a_corrupt_recovered_segment_reports_the_join_failure() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not found; skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m3-joinbad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::start(small_settings(&dir), scenes());
    wait_for("the first frame", || engine.preview());
    let base = engine.start_recording().expect("start recording");

    // 1.5 s, then a hard kill. Whether a cluster reached the disk by then depends on the muxer's
    // buffering — the pinned CI build leaves a demuxable file, gyan leaves a header only — so make
    // the corruption explicit: keep the EBML header alone, which no build can demux.
    std::thread::sleep(Duration::from_millis(1500));
    kill_output(&engine, "Recording encoder");
    let mut header = std::fs::read(&base).expect("the failed segment exists");
    header.truncate(64);
    std::fs::write(&base, &header).expect("truncate the failed segment to its header");
    let corrupt_bytes = std::fs::read(&base).expect("the failed segment exists");
    let recovered = wait_for("the recovered segment", || {
        let st = engine.status();
        let path = st.recording_path.clone()?;
        (path != base && st.recording.active).then_some(path)
    });
    std::thread::sleep(Duration::from_secs(2));
    engine.stop_recording();
    let failure = wait_for("the join failure", || {
        engine.drain_events().iter().find_map(|e| match e {
            EngineEvent::Error(m) if m.contains("Recording join failed") => Some(m.clone()),
            _ => None,
        })
    });
    println!("{failure}");
    assert!(
        failure.contains(&base.display().to_string()),
        "the report names the segment that stopped the join: {failure}"
    );
    assert_eq!(
        std::fs::read(&base).unwrap(),
        corrupt_bytes,
        "the failed segment must be untouched"
    );
    assert!(recovered.is_file());
    let joined_count = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("(joined)"))
        .count();
    assert_eq!(joined_count, 0, "a failed join writes no file");
    let _ = std::fs::remove_dir_all(&dir);
}
