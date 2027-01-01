//! Handle/thread slope for repeated source add/remove through the engine (AUDIT-HANDLES.md).
//!
//! One engine (CPU renderer, no audio devices, no outputs); a test-pattern source is added to the
//! scene and then removed fifty times. That drives the engine's `sync_sources` create/retire path,
//! including the `source-stop` helper thread that drops the retired source off the render loop. A
//! growth in handles or threads is a leaked source or a retired source that never finished.
//!
//! Run with `cargo test -p ferrous-engine --test handle_cycles -- --nocapture`.

use std::time::{Duration, Instant};

use ferrous_core::{
    AudioSettings, RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings,
};
use ferrous_engine::Engine;

const CYCLES: usize = 50;

/// The slope this path must hold once one-time initialisation has settled: zero. The earlier
/// "+1.68 to +1.90 handles/cycle" reading (AUDIT-HANDLES R4) was an artefact of the measurement
/// window, not a leak: `Engine::start` spawns the `sysmon` thread, which deliberately sleeps 5 s
/// before opening NVML/GPU counters (ferrous-sysmon, to avoid driver crashes during renderer
/// startup). That one-time batch of ~95 handles landed inside the 8 s cycle window and was
/// attributed to the cycles. Waiting for the handle count to stabilise before the baseline makes
/// the slope honest again; the allowance below only absorbs counting noise.
const ALLOWED_HANDLES_PER_CYCLE: f64 = 0.1;

/// Threads the count may differ by, for noise: a pool that grew once is not a slope.
const ALLOWED_THREADS: u32 = 2;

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
    /// The process's threads on Linux; 0 where there is no `/proc`.
    pub fn threads() -> u32 {
        std::fs::read_dir("/proc/self/task").map_or(0, |tasks| tasks.count() as u32)
    }
}

fn settings() -> Settings {
    Settings {
        video: VideoSettings {
            base_width: 320,
            base_height: 180,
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
        },
        audio: AudioSettings {
            desktop_enabled: false,
            mic_enabled: false,
            ..AudioSettings::default()
        },
        ..Settings::default()
    }
}

fn with_source() -> SceneCollection {
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 320,
            height: 180,
        },
    );
    scenes
}

fn without_source() -> SceneCollection {
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    scenes
}

fn cycle(engine: &Engine) {
    engine.set_scenes(&with_source());
    std::thread::sleep(Duration::from_millis(80));
    engine.set_scenes(&without_source());
    std::thread::sleep(Duration::from_millis(80));
}

/// Waits until one-time initialisation that lands after `Engine::start` is done, so its handles
/// are not counted as a leak. The sysmon thread sleeps 5 s before opening NVML/GPU counters
/// (ferrous-sysmon), so stability alone is not enough: the count is flat for seconds *before*
/// that batch lands. Require at least 6 s since start and a full second of an unchanged count.
/// Bounded: a count that never settles still gets measured, not waited on forever.
fn wait_handles_stable(started: Instant) {
    let mut previous = sys::handles();
    let mut changed_at = Instant::now();
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(250));
        let now = sys::handles();
        if now != previous {
            previous = now;
            changed_at = Instant::now();
        }
        if started.elapsed() >= Duration::from_secs(6)
            && changed_at.elapsed() >= Duration::from_secs(1)
        {
            return;
        }
    }
}

/// Waits until the cycles' short-lived threads have ended: each start and each `source-stop` runs on
/// a thread of its own, and on a runner that other tests keep busy they are still queued when the
/// last cycle returns (18 were left after half a second on 2026-12-31, with no handle leaked).
/// Bounded: threads that really leaked never end, so they are still there for the assertion.
fn wait_threads_back(expected: u32) {
    let deadline = Instant::now() + Duration::from_secs(60);
    std::thread::sleep(Duration::from_millis(500));
    while sys::threads() > expected && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn fifty_source_add_remove_cycles_have_a_zero_handle_and_thread_slope() {
    let started = Instant::now();
    let engine = Engine::start(settings(), without_source());
    // Let the render loop and the empty scene settle, and warm the one-off threads/state.
    std::thread::sleep(Duration::from_millis(500));
    cycle(&engine);
    // One-time initialisation (sysmon's delayed GPU counters) must be done before the baseline,
    // or its handles are misread as a per-cycle leak.
    wait_handles_stable(started);

    let handles_before = sys::handles();
    let threads_before = sys::threads();
    let started = Instant::now();
    for _ in 0..CYCLES {
        cycle(&engine);
    }
    let elapsed = started.elapsed();
    wait_threads_back(threads_before + ALLOWED_THREADS);
    let handles_after = sys::handles();
    let threads_after = sys::threads();
    let dh = handles_after as i64 - handles_before as i64;
    let dt = threads_after as i64 - threads_before as i64;
    println!(
        "source cycles: {CYCLES} add/remove in {elapsed:.2?}; handles {handles_before} -> \
         {handles_after} ({dh:+}, {:+.3}/cycle); threads {threads_before} -> {threads_after} \
         ({dt:+}, {:+.3}/cycle)",
        dh as f64 / CYCLES as f64,
        dt as f64 / CYCLES as f64,
    );
    drop(engine);
    let allowed = ALLOWED_HANDLES_PER_CYCLE * CYCLES as f64 + 2.0;
    assert!(
        dh as f64 <= allowed,
        "handles grew by {dh} over {CYCLES} source cycles ({:.3}/cycle; allowed {allowed:.1} = \
         {ALLOWED_HANDLES_PER_CYCLE:.2}/cycle + 2)",
        dh as f64 / CYCLES as f64
    );
    assert!(
        dt <= i64::from(ALLOWED_THREADS),
        "threads grew by {dt} over {CYCLES} source cycles ({:.3}/cycle)",
        dt as f64 / CYCLES as f64
    );
}
