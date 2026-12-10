//! Handle/thread slope for repeated output start/stop cycles (AUDIT-HANDLES.md).
//!
//! Every cycle starts a real FFmpeg muxer and the output's writer threads, then stops it. A leak
//! would show as a positive slope in the process's handle count or thread count. The numbers are
//! printed; the assertion is the "zero is the answer" one with a small allowance for lazily created
//! process-wide state (the log writer, the probe cache) already warmed by the first cycle.
//!
//! Run with `cargo test -p ferrous-output --test handle_cycles -- --nocapture`.

use std::time::{Duration, Instant};

use ferrous_core::{
    AudioCodec, ConversionMode, EncoderSettings, RateControl, RecordingFormat, VideoFrame,
    VideoSettings,
};
use ferrous_output::{Output, OutputConfig, Target};

const CYCLES: usize = 50;

#[cfg(windows)]
mod sys {
    #[repr(C)]
    struct ThreadEntry32 {
        dw_size: u32,
        cnt_usage: u32,
        thread_id: u32,
        owner_pid: u32,
        base_pri: i32,
        delta_pri: i32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessHandleCount(process: isize, count: *mut u32) -> i32;
        fn GetCurrentProcessId() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Thread32First(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    pub fn handles() -> u32 {
        let mut count = 0u32;
        // SAFETY: plain kernel32 queries on the current process.
        let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
        assert!(ok != 0, "GetProcessHandleCount failed");
        count
    }

    pub fn threads() -> u32 {
        const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
        // SAFETY: the snapshot is closed before returning; each entry is size-initialised first.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            assert!(snapshot != -1, "CreateToolhelp32Snapshot failed");
            let pid = GetCurrentProcessId();
            let mut entry = ThreadEntry32 {
                dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
                cnt_usage: 0,
                thread_id: 0,
                owner_pid: 0,
                base_pri: 0,
                delta_pri: 0,
                flags: 0,
            };
            let mut count = 0u32;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.owner_pid == pid {
                    count += 1;
                }
                entry.dw_size = std::mem::size_of::<ThreadEntry32>() as u32;
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            let _ = CloseHandle(snapshot);
            count
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn handles() -> u32 {
        0
    }
    pub fn threads() -> u32 {
        0
    }
}

fn ffmpeg_ok() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok()
}

fn config(path: std::path::PathBuf) -> OutputConfig {
    OutputConfig {
        ffmpeg: "ffmpeg".into(),
        target: Target::File {
            path,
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
    }
}

/// One start → a few frames → stop → file removed.
fn cycle(i: usize) {
    let path = std::env::temp_dir().join(format!(
        "ferrous-handle-cycle-{}-{i}.mkv",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let out = Output::start(config(path.clone()), vec![]).expect("output starts");
    let frame = VideoFrame::solid(320, 180, [10, 20, 30, 255]);
    for _ in 0..3 {
        out.push_frame(&frame);
        std::thread::sleep(Duration::from_millis(10));
    }
    let report = out.stop_report();
    assert!(report.is_ok(), "{report:?}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn fifty_output_cycles_have_a_zero_handle_and_thread_slope() {
    if !ffmpeg_ok() {
        eprintln!("no ffmpeg; skipping");
        return;
    }
    // Warm process-wide state (the log writer, the queue-size probe cache) so the first cycle does
    // not look like a leak. The probe must be warmed explicitly: the app does it at engine start,
    // and on a build that refuses `-thread_queue_size` in front of an input (the pinned CI FFmpeg)
    // a cold first cycle fails at input open before it can warm anything.
    ferrous_output::prewarm_ffmpeg(std::path::Path::new("ffmpeg"));
    cycle(0);
    let handles_before = sys::handles();
    let threads_before = sys::threads();

    let started = Instant::now();
    for i in 1..=CYCLES {
        cycle(i);
    }
    let elapsed = started.elapsed();
    // Let any stop helper finish before the final count.
    std::thread::sleep(Duration::from_millis(500));
    let handles_after = sys::handles();
    let threads_after = sys::threads();
    let dh = handles_after as i64 - handles_before as i64;
    let dt = threads_after as i64 - threads_before as i64;
    println!(
        "output cycles: {CYCLES} start/stop in {elapsed:.2?}; handles {handles_before} -> \
         {handles_after} ({dh:+}, {:+.3}/cycle); threads {threads_before} -> {threads_after} \
         ({dt:+}, {:+.3}/cycle)",
        dh as f64 / CYCLES as f64,
        dt as f64 / CYCLES as f64,
    );
    assert!(
        dh <= 2,
        "handles grew by {dh} over {CYCLES} output cycles ({:.3}/cycle)",
        dh as f64 / CYCLES as f64
    );
    assert!(
        dt <= 2,
        "threads grew by {dt} over {CYCLES} output cycles ({:.3}/cycle)",
        dt as f64 / CYCLES as f64
    );
}
