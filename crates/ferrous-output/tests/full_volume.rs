//! Opt-in evidence: what a **full volume** does to a recording and to a replay save.
//!
//! These tests need a small, nearly-empty volume to fill. Point `FERROUS_FULL_VOLUME` at a directory
//! on one (the 2026-12-08 measurement used a 64 MB VHD mounted as `F:\`) and run them serially:
//!
//! ```powershell
//! $env:FERROUS_FULL_VOLUME = "F:\"
//! cargo test -p ferrous-output --test full_volume -- --nocapture --test-threads=1
//! ```
//!
//! Without the variable both tests skip: filling the developer's real disk is not a test.
//!
//! What they assert, and why it is not a unit test:
//! * a recording that runs out of space **stops**, is classified `Disk`, is **not retried**, its
//!   message names the path and the free space, and the file it leaves **plays up to the last
//!   packet it managed to write** (the data was flushed as it went; there is no trailer to lose);
//! * a replay save onto the same volume **fails loudly**, names the destination, leaves **no clip**
//!   (not even a 0-byte one) and leaves the ring byte-identical.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ferrous_core::{
    AudioCodec, ConversionMode, EncoderSettings, RateControl, RecordingFormat, VideoFrame,
    VideoSettings,
};
use ferrous_output::{is_recoverable, save_replay, FailureClass, Output, OutputConfig, Target};

/// One test at a time: both fill the same volume.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const W: u32 = 320;
const H: u32 = 180;
const FPS: u32 = 30;

fn volume() -> Option<PathBuf> {
    std::env::var_os("FERROUS_FULL_VOLUME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
}

fn have_ffmpeg() -> bool {
    // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
    // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
    // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(have_ffmpeg_uncached)
}

fn have_ffmpeg_uncached() -> bool {
    let available = std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok()
        && std::process::Command::new("ffprobe")
            .arg("-version")
            .output()
            .is_ok();
    if available {
        // The app prewarms the `-thread_queue_size` probe at engine start; this test starts an
        // output directly, so a build that refuses the option in front of an input (the pinned CI
        // FFmpeg) would fail at input open without this.
        ferrous_output::prewarm_ffmpeg(std::path::Path::new("ffmpeg"));
    }
    available
}

/// Removes files this test suite may have left on the volume, so either test can run first.
fn clean(volume: &Path) {
    for entry in std::fs::read_dir(volume).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("ferrous-full-") || name == "filler.bin" {
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

/// Writes 1 MiB blocks until the volume refuses, then returns the number of bytes written.
fn fill(volume: &Path) -> u64 {
    let path = volume.join("filler.bin");
    let file = std::fs::File::create(&path).expect("create the filler");
    let mut file = std::io::BufWriter::new(file);
    let block = vec![0x5au8; 1 << 20];
    let mut written = 0u64;
    loop {
        if file.write_all(&block).is_err() {
            break;
        }
        written += block.len() as u64;
    }
    let _ = file.flush();
    // Anything buffered but not yet on disk cannot be counted as "free space consumed".
    written
}

/// Incompressible-ish BGRA: a lossless x264 run of this fills a small volume quickly.
fn noisy_frame(seed: u64) -> VideoFrame {
    let mut data = Vec::with_capacity((W * H * 4) as usize);
    let mut x = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    for _ in 0..(W * H) {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let v = (x >> 33) as u8;
        data.extend_from_slice(&[v, v.wrapping_add(85), v.wrapping_add(170), 255]);
    }
    VideoFrame::new(W, H, data)
}

fn probe(path: &Path, entries: &str) -> String {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", entries, "-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("ffprobe");
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The recording must stop cleanly-enough that the bytes it wrote are playable, with an actionable
/// message and no retry.
#[test]
fn a_recording_on_a_full_volume_stops_playable_and_is_not_retried() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let Some(volume) = volume() else {
        eprintln!("FERROUS_FULL_VOLUME not set; skipping");
        return;
    };
    if !have_ffmpeg() {
        eprintln!("no ffmpeg/ffprobe; skipping");
        return;
    }
    clean(&volume);
    let dir = volume.join(format!("ferrous-full-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create the recording folder");
    let path = dir.join("full.mkv");

    let cfg = OutputConfig {
        ffmpeg: PathBuf::from("ffmpeg"),
        target: Target::File {
            path: path.clone(),
            format: RecordingFormat::Mkv,
        },
        video: VideoSettings {
            base_width: W,
            base_height: H,
            output_width: W,
            output_height: H,
            fps: FPS,
            conversion: ConversionMode::Ferrous,
            ..Default::default()
        },
        encoder: EncoderSettings {
            encoder: "libx264".into(),
            rate_control: RateControl::Quality,
            quality: 0, // lossless: the volume fills in seconds, not minutes
            preset: "ultrafast".into(),
            ..EncoderSettings::recording_default()
        },
        audio_codec: AudioCodec::Aac,
        audio_bitrate_kbps: 128,
        audio_tracks: vec![],
    };
    let out = Output::start(cfg, vec![]).expect("start the recording");
    let started = Instant::now();
    let mut frame = 0u64;
    while out.is_running() && started.elapsed() < Duration::from_secs(120) {
        out.push_frame(&noisy_frame(frame));
        frame += 1;
        std::thread::sleep(Duration::from_millis(1000 / u64::from(FPS)));
    }
    let report = out.stop_report();
    let error = report.error.clone().unwrap_or_default();
    println!(
        "full volume: stopped after {:?}, {} frames, {} bytes on disk, status {:?}",
        started.elapsed(),
        report.frames_written,
        report.bytes_written,
        report.status
    );
    println!("full volume: error = {error}");

    assert!(
        !out.is_running(),
        "the output must stop when the volume is full, not keep reporting live"
    );
    assert_eq!(
        out.failure_class(),
        Some(FailureClass::Disk),
        "a full volume is a disk failure: {error}"
    );
    assert!(
        !is_recoverable(&out.failure().expect("a recorded failure")),
        "a full volume must not be retried"
    );
    assert!(report.frames_written > 0, "some frames reached the file");
    assert!(
        error.contains(&path.display().to_string()),
        "the message names the path: {error}"
    );
    assert!(
        error.contains("free"),
        "the message names the free space: {error}"
    );

    let duration: f64 = probe(&path, "format=duration")
        .trim()
        .parse()
        .unwrap_or(0.0);
    let video_packets: u64 = probe(&path, "stream=codec_type").lines().count() as u64;
    println!("full volume: file plays for {duration:.2} s, {video_packets} stream(s)");
    assert!(
        duration > 0.5,
        "the file must hold the seconds it recorded before the volume filled, got {duration:.2} s"
    );
    assert!(
        video_packets >= 1,
        "the file must still have a video stream"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A save onto a full volume fails loudly, leaves no clip, and does not touch the ring.
#[test]
fn a_replay_save_onto_a_full_volume_fails_loudly_and_leaves_the_ring() {
    let _serial = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let Some(volume) = volume() else {
        eprintln!("FERROUS_FULL_VOLUME not set; skipping");
        return;
    };
    if !have_ffmpeg() {
        eprintln!("no ffmpeg/ffprobe; skipping");
        return;
    }
    clean(&volume);
    let free_before = std::process::Command::new("fsutil")
        .args(["volume", "diskfree", &volume.to_string_lossy()])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    println!("full volume: before filling:\n{free_before}");

    // The ring lives on the normal temp volume; only the clip destination is full.
    let ring = std::env::temp_dir().join(format!("ferrous-full-ring-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ring);
    std::fs::create_dir_all(&ring).unwrap();
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30",
            "-t",
            "2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "30",
            "-f",
            "segment",
            "-segment_time",
            "2",
            "-segment_format",
            "mpegts",
        ])
        .arg(ring.join("seg%03d.ts"))
        .status()
        .expect("segmenter")
        .success();
    assert!(ok, "the ring segments were produced");
    let before = ring_contents(&ring);
    assert!(!before.is_empty());

    let written = fill(&volume);
    println!("full volume: filler wrote {written} bytes");

    let out = volume.join("clip.mkv");
    let error = save_replay(Path::new("ffmpeg"), &ring, 2, 2, &out, RecordingFormat::Mkv)
        .expect_err("a save onto a full volume must fail");
    let text = format!("{error:#}");
    println!("full volume: save error = {text}");
    assert!(
        text.contains(&out.display().to_string()),
        "the error names the destination: {text}"
    );
    assert!(
        text.contains("free"),
        "the error names the free space: {text}"
    );
    assert!(!out.exists(), "no clip (not even a 0-byte one) may be left");
    assert_eq!(
        ring_contents(&ring),
        before,
        "the replay ring must be byte-identical"
    );
    let _ = std::fs::remove_dir_all(&ring);
    clean(&volume);
}

fn ring_contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ts"))
        .map(|p| {
            let bytes = std::fs::read(&p).unwrap_or_default();
            (p, bytes)
        })
        .collect();
    out.sort();
    out
}
