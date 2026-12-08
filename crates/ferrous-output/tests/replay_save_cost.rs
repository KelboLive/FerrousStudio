//! Opt-in: what a replay save of a **long ring** costs.
//!
//! Point `FERROUS_REPLAY_RING` at a ring directory of 2 s MPEG-TS segments (the 2026-12-08
//! measurement used 150 segments / 770 MB, a 5-minute ring at 20 Mbit/s) and run:
//!
//! ```powershell
//! $env:FERROUS_REPLAY_RING = "D:\soak\r5\ring"
//! cargo test -p ferrous-output --test replay_save_cost -- --nocapture
//! ```
//!
//! It prints, and asserts only that the clip is produced:
//!
//! * the ring's size (the upper bound of anything a save must read);
//! * `pure copy`: the same bytes copied to `%TEMP%`, i.e. what a full staging snapshot costs on its
//!   own (this is the I/O the direct-feeder change removes);
//! * `save`: the whole save (read + mux + trailer).
//!
//! Without the variable the test skips: it is a measurement, not a gate.

use std::path::{Path, PathBuf};
use std::time::Instant;

use ferrous_core::RecordingFormat;
use ferrous_output::save_replay;

#[test]
fn a_long_ring_save_reports_its_cost() {
    let Some(ring) = std::env::var_os("FERROUS_REPLAY_RING").map(PathBuf::from) else {
        eprintln!("FERROUS_REPLAY_RING not set; skipping");
        return;
    };
    if !ring.is_dir() {
        eprintln!("{} is not a directory; skipping", ring.display());
        return;
    }
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("no ffmpeg; skipping");
        return;
    }
    let segments: Vec<PathBuf> = std::fs::read_dir(&ring)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ts"))
        .collect();
    let ring_bytes: u64 = segments
        .iter()
        .filter_map(|p| p.metadata().ok())
        .map(|m| m.len())
        .sum();
    println!(
        "ring: {} segments, {:.1} MB",
        segments.len(),
        ring_bytes as f64 / 1e6
    );

    // The cost of a *whole-selection* staging copy: read every byte, write it to %TEMP%. That is
    // the work the head-only staging removed (it now stages the oldest 10 s only).
    let scratch = std::env::temp_dir().join(format!("ferrous-ring-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let copy_started = Instant::now();
    let mut copied = 0u64;
    for (i, segment) in segments.iter().enumerate() {
        let dst = scratch.join(format!("{i:04}.ts"));
        if std::fs::copy(segment, &dst).is_ok() {
            copied += dst.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    let copy_time = copy_started.elapsed();
    println!(
        "whole-selection copy (the removed work): {copied} B in {copy_time:.2?} ({:.0} MB/s)",
        copied as f64 / 1e6 / copy_time.as_secs_f64().max(1e-9)
    );
    let avg_segment = ring_bytes / segments.len().max(1) as u64;
    println!(
        "head staged now: ~{:.1} MB (the oldest 10 s; average segment {:.1} MB)",
        (avg_segment * 5) as f64 / 1e6,
        avg_segment as f64 / 1e6
    );
    let _ = std::fs::remove_dir_all(&scratch);

    let out = std::env::temp_dir().join(format!("ferrous-ring-save-{}.mkv", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let started = Instant::now();
    save_replay(
        Path::new("ffmpeg"),
        &ring,
        300,
        2,
        &out,
        RecordingFormat::Mkv,
    )
    .expect("the ring saves");
    let elapsed = started.elapsed();
    let clip = out.metadata().map(|m| m.len()).unwrap_or(0);
    println!(
        "save: {elapsed:.2?} for a {:.1} MB clip ({:.0} MB/s against the ring)",
        clip as f64 / 1e6,
        copied as f64 / 1e6 / elapsed.as_secs_f64().max(1e-9)
    );
    assert!(clip > 0, "the save produced a clip");
    let _ = std::fs::remove_file(&out);
}
