//! Handle/thread slope for repeated audio-engine start/reopen cycles (AUDIT-HANDLES.md).
//!
//! A cycle starts the audio engine (its device thread, mixer thread and loudness thread), then drops
//! it, which stops and joins all three. Desktop and mic capture are off and the monitor device is a
//! name that does not exist, so no real WASAPI stream is opened: what is measured is the thread and
//! COM/handle bookkeeping of the start/stop path, not a live device. The successful open/replace
//! path (`store_stream` dropping the old `cpal::Stream`) is covered by the audio crate's own tests
//! and the FFI audio test that performs a real device switch.
//!
//! Run with `cargo test -p ferrous-audio --test handle_cycles -- --nocapture`.

use std::time::{Duration, Instant};

use ferrous_audio::AudioEngine;
use ferrous_core::AudioSettings;

const CYCLES: usize = 50;

/// The allowed slope, in handles per engine start/drop cycle (AUDIT-HANDLES.md §1.3, §2.4).
///
/// **Zero.** The previous +1/cycle residual was the MMCSS task handle returned by
/// `AvSetMmThreadCharacteristicsW` in `mix_loop`; a kernel handle belongs to the process, not the
/// thread that opened it, so joining the mixer thread did not close it. `mix_loop` now holds an
/// `MmcssRegistration` guard whose `Drop` calls `AvRevertMmThreadCharacteristics` on every exit
/// path, so the residual is closed.
///
/// `HANDLE_SLACK` is measurement noise only (the test binary also runs the harness and other
/// tests' leftovers). It is not a blessed per-cycle residual: a leak of even one handle per cycle
/// is 50 over this run and fails immediately.
const ALLOWED_HANDLES_PER_CYCLE: f64 = 0.0;
/// Process-wide noise: the test binary also runs the harness and other tests' leftovers.
const HANDLE_SLACK: f64 = 2.0;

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

fn settings() -> AudioSettings {
    AudioSettings {
        desktop_enabled: false,
        mic_enabled: false,
        // A device that does not exist: no real stream is opened, so this only measures the
        // engine's own thread/COM lifecycle.
        monitor_device: Some("ferrous-handle-cycle-no-such-device".into()),
        ..AudioSettings::default()
    }
}

fn cycle() {
    let engine = AudioEngine::start(&settings());
    drop(engine);
}

#[test]
fn fifty_audio_engine_cycles_have_a_zero_handle_and_thread_slope() {
    cycle(); // warm COM/cpal process state
    let handles_before = sys::handles();
    let threads_before = sys::threads();
    let started = Instant::now();
    for _ in 0..CYCLES {
        cycle();
    }
    let elapsed = started.elapsed();
    std::thread::sleep(Duration::from_millis(500));
    let handles_after = sys::handles();
    let threads_after = sys::threads();
    let dh = handles_after as i64 - handles_before as i64;
    let dt = threads_after as i64 - threads_before as i64;
    println!(
        "audio engines: {CYCLES} start/drop in {elapsed:.2?}; handles {handles_before} -> \
         {handles_after} ({dh:+}, {:+.3}/cycle); threads {threads_before} -> {threads_after} \
         ({dt:+}, {:+.3}/cycle)",
        dh as f64 / CYCLES as f64,
        dt as f64 / CYCLES as f64,
    );
    let allowed = ALLOWED_HANDLES_PER_CYCLE * CYCLES as f64 + HANDLE_SLACK;
    assert!(
        dh as f64 <= allowed,
        "handles grew by {dh} over {CYCLES} audio cycles ({:.3}/cycle; allowed {allowed:.1})",
        dh as f64 / CYCLES as f64
    );
    assert!(
        dt <= 2,
        "threads grew by {dt} over {CYCLES} audio cycles ({:.3}/cycle)",
        dt as f64 / CYCLES as f64
    );
}
