//! Opt-in measurement: what the one-off `-thread_queue_size` probe costs, and that moving it to
//! `prewarm_ffmpeg` leaves the first output start no slower than the second.
//!
//! Run it in its own process (an integration test is one), so the probe is genuinely cold:
//!
//! ```powershell
//! cargo test -p ferrous-output --test prewarm -- --nocapture
//! ```
//!
//! It prints the cold probe cost and three start times for the first output and three for the
//! second (best of each, so process-spawn noise does not decide a 5 ms question). The assertion is
//! the stated margin: the first start may not be more than **50 ms** slower than the second.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferrous_core::{
    AudioCodec, ConversionMode, EncoderSettings, RateControl, RecordingFormat, VideoSettings,
};
use ferrous_output::{prewarm_ffmpeg, Output, OutputConfig, Target};

/// Stated margin: the first start after launch may not exceed the second by more than this.
const MARGIN: Duration = Duration::from_millis(50);

fn cfg(tag: &str) -> (OutputConfig, PathBuf) {
    let path =
        std::env::temp_dir().join(format!("ferrous-prewarm-{}-{tag}.mkv", std::process::id()));
    let _ = std::fs::remove_file(&path);
    (
        OutputConfig {
            ffmpeg: PathBuf::from("ffmpeg"),
            target: Target::File {
                path: path.clone(),
                format: RecordingFormat::Mkv,
            },
            video: VideoSettings {
                base_width: 320,
                base_height: 180,
                output_width: 320,
                output_height: 180,
                fps: 30,
                conversion: ConversionMode::Ferrous,
                ..Default::default()
            },
            encoder: EncoderSettings {
                encoder: "libx264".into(),
                rate_control: RateControl::Quality,
                quality: 30,
                preset: "ultrafast".into(),
                ..EncoderSettings::recording_default()
            },
            audio_codec: AudioCodec::Aac,
            audio_bitrate_kbps: 128,
            audio_tracks: vec![],
        },
        path,
    )
}

fn have_ffmpeg() -> bool {
    // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
    // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
    // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(have_ffmpeg_uncached)
}

fn have_ffmpeg_uncached() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok()
}

/// Spawns an output and stops it at once: the cost measured is the start (listeners, probe, FFmpeg
/// spawn, writer threads), which is exactly the part the probe was inline in.
fn start_once(tag: &str) -> Duration {
    let (cfg, path) = cfg(tag);
    let started = Instant::now();
    let out = Output::start(cfg, vec![]).expect("the output starts");
    let elapsed = started.elapsed();
    let _ = out.stop_report();
    let _ = std::fs::remove_file(path);
    elapsed
}

#[test]
fn the_first_start_after_launch_is_not_slower_than_the_second() {
    if !have_ffmpeg() {
        eprintln!("no ffmpeg; skipping");
        return;
    }
    let cold = Instant::now();
    prewarm_ffmpeg(std::path::Path::new("ffmpeg"));
    let probe = cold.elapsed();
    println!("cold probe (prewarm): {probe:?}");

    let first = (0..3)
        .map(|i| start_once(&format!("first-{i}")))
        .min()
        .expect("three starts");
    let second = (0..3)
        .map(|i| start_once(&format!("second-{i}")))
        .min()
        .expect("three starts");
    println!("first output start (best of 3):  {first:?}");
    println!("second output start (best of 3): {second:?}");
    println!(
        "difference (first - second): {:?} (margin {MARGIN:?})",
        first.saturating_sub(second)
    );
    assert!(
        first <= second + MARGIN,
        "the first start paid more than {MARGIN:?} over the second: {first:?} vs {second:?} \
         (the probe cost {probe:?} before it was moved to `prewarm_ffmpeg`)"
    );
}
