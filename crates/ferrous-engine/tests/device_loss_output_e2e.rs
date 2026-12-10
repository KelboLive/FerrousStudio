//! M2 stage 3 acceptance: running outputs survive a GPU device rebuild.
//!
//! The loss is the debug hook (`FERROUS_FORCE_DEVICE_LOSS=N,M`: the compositor device is destroyed on
//! rendered frame N and every M frames after it), so these tests exist only in debug builds, and they
//! need a Windows machine with a GPU adapter (and NVENC for the zero-copy ones). Without one they
//! print `SKIP` and pass: a skipped run proves nothing, so read the output.
//!
//! What is asserted, per the stage 3 brief:
//! * a zero-copy recording rolls a new `(recovered N)` segment per loss, the segment before the loss is
//!   byte-identical afterwards, every segment parses with `ffprobe`, and the segments add up to roughly
//!   the wall time (the gap is at most the rebuild itself);
//! * an FFmpeg-process recording continues in the same file, with the last picture repeated over the gap;
//! * the replay buffer saves a valid clip after the rebuild;
//! * ten losses in a row leave `1 + 10` playable segments, epoch +1 each, no orphan `ffmpeg.exe`;
//! * a rebuild failure is a recoverable `device` failure for M3, and the restart's IDR request reaches
//!   the encoder control (the contract the stream path relies on, which needs no ingest).
//!
//! Knobs: `E2E_CYCLES` (losses in the long test, default 10), `E2E_EVERY` (frames between losses,
//! default 180 = 6 s at 30 fps).

#![cfg(debug_assertions)]
#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ferrous_core::{
    RecordingFormat, RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings,
};
use ferrous_engine::{Engine, EngineEvent};

/// The hook and the storm override are process environment, and each engine reads them once at start:
/// one engine at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const FPS: u32 = 30;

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

fn settings(dir: &Path, zero_copy: bool) -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 1280,
        base_height: 720,
        output_width: 1280,
        output_height: 720,
        fps: FPS,
        renderer: RendererMode::Auto,
        vertical: None,
        conversion: ferrous_core::ConversionMode::Ferrous,
        gpu_priority: false,
        zero_copy_encoding: zero_copy,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record.folder = dir.to_path_buf();
    settings.record.format = RecordingFormat::Mkv;
    settings.replay.seconds = 4;
    if zero_copy {
        settings.record.encoder.encoder = "h264_nvenc".into();
    } else {
        settings.record.encoder.encoder = "libx264".into();
        settings.record.encoder.preset = String::new();
    }
    settings
}

fn scenes() -> SceneCollection {
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 1280,
            height: 720,
        },
    );
    scenes
}

fn wait_for<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn mkv_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "mkv"))
        .collect();
    v.sort();
    v
}

fn probe(path: &Path, entries: &[&str]) -> String {
    let mut cmd = Command::new("ffprobe");
    cmd.args(["-v", "error", "-count_frames", "-select_streams", "v:0"]);
    for e in entries {
        cmd.args(["-show_entries", e]);
    }
    let out = cmd
        .args(["-of", "default=nw=1"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffprobe cannot parse {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// (video frames, container duration in seconds) of a segment that must be playable.
fn frames_and_duration(path: &Path) -> (u64, f64) {
    let text = probe(path, &["stream=nb_read_frames", "format=duration"]);
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    (get("nb_read_frames=") as u64, get("duration="))
}

/// `ffmpeg.exe` processes on the machine (the test compares before and after, since the machine may be
/// running others).
fn ffmpeg_processes() -> usize {
    #[cfg(windows)]
    {
        let out = Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ffmpeg.exe", "/FO", "CSV", "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        out.lines()
            .filter(|l| l.to_ascii_lowercase().contains("ffmpeg.exe"))
            .count()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn fingerprint(path: &Path) -> (u64, u64) {
    use std::hash::{Hash, Hasher};
    let bytes = std::fs::read(path).unwrap();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    (bytes.len() as u64, h.finish())
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Sets the hook for the next engine and clears it afterwards.
struct Hook;
impl Hook {
    fn set(first: u32, every: u32) -> Self {
        std::env::set_var("FERROUS_FORCE_DEVICE_LOSS", format!("{first},{every}"));
        // Cycles a few seconds apart are not a storm; the production rule (3 in 30 s -> CPU) is stage 2's.
        std::env::set_var("FERROUS_REBUILD_STORM", "1,3");
        Hook
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        std::env::remove_var("FERROUS_FORCE_DEVICE_LOSS");
        std::env::remove_var("FERROUS_REBUILD_STORM");
    }
}

/// One rebuild as the status reported it.
#[derive(Debug, Clone)]
struct Rebuild {
    epoch: u64,
    gap_ms: u64,
    restarted: u32,
    repeated: u32,
    at: Instant,
}

fn is_gpu(engine: &Engine) -> bool {
    engine.status().renderer.starts_with("GPU")
}

/// Drains events and watches the status until `resets` rebuilds have happened and the recording is
/// running again (or the output stayed up), returning every rebuild seen and every event.
fn watch_rebuilds(
    engine: &Engine,
    resets: u64,
    timeout: Duration,
    events: &mut Vec<EngineEvent>,
) -> Vec<Rebuild> {
    let mut seen: Vec<Rebuild> = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut last = engine.status().gpu_resets;
    loop {
        events.extend(engine.drain_events());
        let st = engine.status();
        if st.gpu_resets != last {
            // Epoch moves by exactly one per rebuild; resets can only be observed one at a time here
            // because the losses are seconds apart.
            assert_eq!(
                st.gpu_resets,
                last + 1,
                "the rebuild count jumped from {last} to {}",
                st.gpu_resets
            );
            last = st.gpu_resets;
            seen.push(Rebuild {
                epoch: st.gpu_epoch,
                gap_ms: st.gpu_gap_ms,
                restarted: st.gpu_outputs_restarted,
                repeated: st.gpu_frames_repeated,
                at: Instant::now(),
            });
        }
        if st.gpu_resets >= resets && !st.gpu_recovering && !st.recording.reconnecting {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "timed out: {} of {resets} rebuilds seen, status {:?}",
            st.gpu_resets,
            (st.gpu_epoch, st.gpu_recovering, st.recording.reconnecting)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_saved(engine: &Engine, what: &str, events: &mut Vec<EngineEvent>) {
    wait_for(what, 40, || {
        events.extend(engine.drain_events());
        events
            .iter()
            .any(|e| format!("{e:?}").contains(what))
            .then_some(())
    });
}

/// Records through `cycles` forced losses and checks the files. `zero_copy` selects an in-process
/// NVENC recording (a segment per loss) or an FFmpeg-process one (one file, picture repeated).
fn record_through_losses(zero_copy: bool, cycles: u32, every: u32) {
    if !have_ffmpeg() {
        eprintln!("SKIP: ffmpeg/ffprobe not found");
        return;
    }
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "ferrous-m2s3-{}-{}-{}",
        if zero_copy { "zc" } else { "ff" },
        cycles,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let first_loss = 150; // 5 s after the engine starts: the recording is well under way
    let _hook = Hook::set(first_loss, every);
    let ffmpeg_before = ffmpeg_processes();

    let engine = Engine::start(settings(&dir, zero_copy), scenes());
    wait_for("the first frame", 90, || engine.preview());
    if !is_gpu(&engine) {
        eprintln!(
            "SKIP: no GPU compositor here ({}); the hook has nothing to destroy",
            engine.status().renderer
        );
        return;
    }
    let first = match engine.start_recording() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("SKIP: the recording could not start here: {e:#}");
            return;
        }
    };
    let started = Instant::now();
    let mut events = Vec::new();
    let rebuilds = watch_rebuilds(
        &engine,
        u64::from(cycles),
        Duration::from_secs(u64::from(first_loss + every * cycles) / u64::from(FPS) + 60),
        &mut events,
    );
    // Let the last recovered segment run for a few seconds, then stop.
    std::thread::sleep(Duration::from_secs(4));
    events.extend(engine.drain_events());
    let st = engine.status();
    let wall = started.elapsed().as_secs_f64();
    let _ = engine.stop_recording();
    wait_saved(&engine, "Recording saved", &mut events);

    // Epoch +1 per loss, nothing fell back to the CPU.
    assert_eq!(st.gpu_resets, u64::from(cycles));
    assert_eq!(st.gpu_epoch, 1 + u64::from(cycles));
    assert!(!st.gpu_cpu_fallback, "the rebuild fell back to the CPU");
    for (i, r) in rebuilds.iter().enumerate() {
        assert_eq!(r.epoch, 2 + i as u64, "epoch per cycle: {rebuilds:?}");
    }
    println!("rebuilds (epoch, picture gap ms, outputs restarted, frames repeated):");
    for r in &rebuilds {
        println!(
            "  epoch {} gap {} ms restarted {} repeated {} (+{:.1} s)",
            r.epoch,
            r.gap_ms,
            r.restarted,
            r.repeated,
            r.at.duration_since(started).as_secs_f64()
        );
    }
    let worst_gap = rebuilds.iter().map(|r| r.gap_ms).max().unwrap_or(0);
    println!("worst picture gap: {worst_gap} ms over {cycles} loss(es)");

    let files = mkv_files(&dir);
    let restarted_total: u32 = rebuilds.iter().map(|r| r.restarted).sum();
    if zero_copy && restarted_total == 0 {
        eprintln!(
            "SKIP: the recording was not encoded in process on this machine (no NVENC session), so \
             the device loss had no session to kill; the FFmpeg-process path is the other test. Files: {files:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let mut total = 0.0;
    if zero_copy {
        // One segment per loss, none touched by a later one.
        assert_eq!(
            restarted_total, cycles,
            "every loss should restart exactly the one recording"
        );
        assert_eq!(
            files.len(),
            1 + cycles as usize,
            "expected the original and {cycles} recovered segment(s): {files:?}"
        );
        assert!(
            files.contains(&first),
            "the original segment is still there"
        );
        for f in &files {
            let (frames, duration) = frames_and_duration(f);
            println!("{}: {frames} frames, {duration:.2} s", f.display());
            assert!(frames > 0, "{} has no video", f.display());
            assert!(duration > 0.3, "{} is {duration:.2} s", f.display());
            total += duration;
        }
        let recovered_events = events
            .iter()
            .filter(|e| matches!(e, EngineEvent::Info(m) if m.contains("Recording recovered") && m.contains("device")))
            .count();
        assert_eq!(
            recovered_events, cycles as usize,
            "one `Recording recovered (device)` per loss; events: {events:#?}"
        );
        for f in files.iter().filter(|f| **f != first) {
            assert!(
                events.iter().any(
                    |e| matches!(e, EngineEvent::Info(m) if m.contains(&f.display().to_string()))
                ),
                "no event names {}",
                f.display()
            );
        }
    } else {
        // The FFmpeg process never died: one file, the picture repeated over each gap.
        assert_eq!(
            restarted_total, 0,
            "an FFmpeg-process recording is not restarted"
        );
        assert_eq!(
            files,
            vec![first.clone()],
            "no new segment may appear: {files:?}"
        );
        let (frames, duration) = frames_and_duration(&first);
        println!("{}: {frames} frames, {duration:.2} s", first.display());
        assert!(frames > 0);
        total = duration;
    }
    // Roughly the expected length: the recording ran `wall` seconds; the gap is the rebuild itself, and
    // an in-process segment loses at most the time between the old session's last packet and the new
    // one's first (a restart's attach and IDR), so allow a second per loss.
    let allowance = 1.0 + f64::from(cycles) * 1.0 + worst_gap as f64 / 1000.0 * f64::from(cycles);
    assert!(
        total >= wall - allowance && total <= wall + 1.0,
        "segments add up to {total:.2} s of a {wall:.2} s recording (allowance {allowance:.1} s)"
    );

    // Byte-identical pre-loss segment: it was finalised when its output was retired, so it is the same
    // now as it was when the next segment appeared.
    let after = fingerprint(&first);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        after,
        fingerprint(&first),
        "the pre-loss segment was modified"
    );

    // Nothing left running.
    assert!(
        engine.output_pids().is_empty(),
        "encoders left behind: {:?}",
        engine.output_pids()
    );
    wait_for("no orphan ffmpeg.exe", 20, || {
        (ffmpeg_processes() <= ffmpeg_before).then_some(())
    });
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One loss in the middle of a zero-copy recording: a new segment, the old one untouched.
#[cfg(windows)]
#[test]
fn a_zero_copy_recording_rolls_a_new_segment_after_a_device_loss() {
    record_through_losses(true, 1, 100_000);
}

/// An FFmpeg-process recording is not restarted: one file, valid, about the right length.
#[cfg(windows)]
#[test]
fn an_ffmpeg_process_recording_continues_in_one_file_after_a_device_loss() {
    record_through_losses(false, 1, 100_000);
}

/// Ten losses while recording: every segment playable, `1 + 10` of them, epoch +1 each, no orphans.
#[cfg(windows)]
#[test]
fn ten_forced_losses_while_recording_leave_playable_segments() {
    record_through_losses(true, env_u32("E2E_CYCLES", 10), env_u32("E2E_EVERY", 180));
}

/// The replay buffer after a rebuild: it restarts from a clean ring, a Save pressed while it restarts is
/// QUEUED (not refused) and written from the restarted ring, and a Save after the restart works too.
#[cfg(windows)]
#[test]
fn replay_saves_a_valid_clip_after_a_device_loss() {
    if !have_ffmpeg() {
        eprintln!("SKIP: ffmpeg/ffprobe not found");
        return;
    }
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!("ferrous-m2s3-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _hook = Hook::set(150, 100_000);
    let engine = Engine::start(settings(&dir, true), scenes());
    wait_for("the first frame", 90, || engine.preview());
    if !is_gpu(&engine) {
        eprintln!(
            "SKIP: no GPU compositor here ({})",
            engine.status().renderer
        );
        return;
    }
    if let Err(e) = engine.start_replay() {
        eprintln!("SKIP: the replay buffer could not start here: {e:#}");
        return;
    }
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(40);
    while engine.status().gpu_resets < 1 {
        assert!(Instant::now() < deadline, "the loss never happened");
        std::thread::sleep(Duration::from_millis(40));
    }
    let restarted = engine.status().gpu_outputs_restarted;
    // The contract: a Save pressed while the buffer is reconnecting is accepted and queued, never
    // refused. It returns the clip's path and a completion at once; the clip is written from the
    // restarted ring after it has filled for a moment.
    let window = Instant::now() + Duration::from_secs(10);
    let mut queued = None;
    while Instant::now() < window {
        if engine.status().replay.reconnecting {
            queued = Some(
                engine
                    .save_replay_with_completion()
                    .expect("a Save while the replay buffer restarts is queued, not refused"),
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!(
        "replay: outputs restarted by the rebuild: {restarted}; Save queued during the restart: {}",
        queued.is_some()
    );
    // Whether the restart window was caught or was too short to catch, the clip must be valid.
    let (path, done) = match queued {
        Some(q) => q,
        None => {
            std::thread::sleep(Duration::from_secs(5));
            engine
                .save_replay_with_completion()
                .expect("save after the rebuild")
        }
    };
    let finished = done
        .recv_timeout(Duration::from_secs(60))
        .expect("the queued save completes");
    finished.expect("the queued save succeeds");
    events.extend(engine.drain_events());
    let (frames, duration) = frames_and_duration(&path);
    println!(
        "replay clip {}: {frames} frames, {duration:.2} s",
        path.display()
    );
    assert!(frames > 0, "the clip has no video");
    assert!(duration > 0.3, "the clip is {duration:.2} s");

    // A second Save, once the new ring has been running, works the usual way.
    std::thread::sleep(Duration::from_secs(4));
    let (path2, done2) = engine
        .save_replay_with_completion()
        .expect("save after the restart");
    done2
        .recv_timeout(Duration::from_secs(60))
        .expect("the second save completes")
        .expect("the second save succeeds");
    let (frames2, duration2) = frames_and_duration(&path2);
    println!(
        "replay clip {}: {frames2} frames, {duration2:.2} s",
        path2.display()
    );
    assert!(frames2 > 0 && duration2 > 0.3);
    events.extend(engine.drain_events());
    let _ = engine.stop_replay();
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The contract the stream path relies on, which needs no ingest: a rebuild fails an in-process
/// encoder output as a `device` failure that M3 treats as recoverable, and the restart's keyframe request
/// reaches the new output's encoder control. (What a live RTMP/SRT ingest would add: seeing the reconnect and that the
/// first video packet after it is an IDR; this harness has no ingest to stand in.)
#[test]
fn a_rebuild_failure_is_a_recoverable_device_failure_and_restarts_with_an_idr() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    if !have_ffmpeg() {
        eprintln!("SKIP: ffmpeg/ffprobe not found");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ferrous-m2s3-contract-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ferrous_output::OutputConfig {
        ffmpeg: "ffmpeg".into(),
        target: ferrous_output::Target::File {
            path: dir.join("contract.mkv"),
            format: RecordingFormat::Mkv,
        },
        video: VideoSettings {
            base_width: 640,
            base_height: 360,
            output_width: 320,
            output_height: 180,
            fps: FPS,
            renderer: RendererMode::Cpu,
            vertical: None,
            conversion: ferrous_core::ConversionMode::Ferrous,
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: false,
            gpu_link_frames: false,
        },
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
    let restart_cfg = cfg.clone();
    let (out, _sink) = ferrous_output::Output::start_encoded_with_keyframe(
        cfg,
        vec![rx.into()],
        "h264",
        Some(Arc::new(move || {
            h.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("encoded output starts");
    for _ in 0..8 {
        let _ = tx.send(Arc::new(vec![0f32; 480 * 2]));
    }
    assert!(out.encoded(), "an in-process encoder output");

    // What the rebuild does to it (see `fail_encoded_outputs`).
    out.stats.fail_classified(
        ferrous_output::FailureClass::Device,
        "GPU device rebuilt: device lost, the encoder session went with it",
    );
    assert!(!out.is_running(), "the supervisor sees a dead output");
    let failure = out.failure().expect("a recorded failure");
    assert_eq!(failure.class, ferrous_output::FailureClass::Device);
    assert!(
        ferrous_output::is_recoverable(&failure),
        "M3 restarts a device failure: {failure:?}"
    );
    assert!(failure.message.starts_with("GPU device rebuilt"));

    // The contract for the dead output: it is stopped, so the request is refused and nothing is
    // forwarded (its session died with the device; an intent is not queued for a session that cannot
    // come back).
    assert_eq!(
        out.request_keyframe(),
        ferrous_output::KeyframeOutcome::NotRunning
    );
    assert_eq!(
        hits.load(Ordering::Relaxed),
        0,
        "a stopped output forwards nothing to the old session"
    );
    let _ = out.stop();

    // The restart (M3) starts a new output on the new compositor's session and forces its IDR through
    // the engine's helper: that is what makes a rebuild always open on an IDR.
    let restarted_hits = Arc::new(AtomicUsize::new(0));
    let r = restarted_hits.clone();
    let (restarted_tx, restarted_rx) = crossbeam_channel::unbounded();
    let (restarted, _restarted_sink) = ferrous_output::Output::start_encoded_with_keyframe(
        ferrous_output::OutputConfig {
            target: ferrous_output::Target::File {
                path: dir.join("contract-restarted.mkv"),
                format: RecordingFormat::Mkv,
            },
            ..restart_cfg
        },
        vec![restarted_rx.into()],
        "h264",
        Some(Arc::new(move || {
            r.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("the restarted encoded output starts");
    for _ in 0..8 {
        let _ = restarted_tx.send(Arc::new(vec![0f32; 480 * 2]));
    }
    assert!(restarted.is_running());
    assert_eq!(
        ferrous_engine::force_restart_idr(&restarted),
        ferrous_output::KeyframeOutcome::Requested,
        "a restarted zero-copy output is asked for an IDR"
    );
    assert_eq!(
        restarted_hits.load(Ordering::Relaxed),
        1,
        "the new session's encoder control was called exactly once"
    );
    let _ = restarted.stop();
    let _ = std::fs::remove_dir_all(&dir);
}
