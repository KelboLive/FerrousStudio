//! Capture threads that outlive their start/drop bound.
//!
//! A capture source owns a worker thread that holds a D3D device, a DXGI/WGC session or an MF
//! reader. Normally that thread ends inside a bounded join. If a driver call hangs, the old code
//! dropped the `JoinHandle`: the thread and everything it held became invisible and were never
//! reaped (AUDIT-HANDLES.md R2/R3). This module is the one place that policy lives:
//!
//! * `reap_or_keep` waits a **bounded** time for the worker to end; if it does, it joins it.
//! * If it does not, the handle is **kept here** (never dropped) and counted. A later
//!   `reap_stuck_captures()` joins the ones that have finished since; the rest stay reported.
//! * `stuck_captures()` is the monotonic count of threads ever kept, `stuck_capture_threads()` the
//!   number currently held. A harness (or the engine's status, later) can publish these.
//!
//! The list is deliberately not capped: dropping an entry would detach exactly the thread this
//! exists to keep visible. A genuinely hung driver therefore grows the list by one per stuck start —
//! that is the leak, made reportable, not hidden. Finished entries are reaped on every
//! `reap_or_keep`/`reap_stuck_captures`, so a driver that eventually returns costs no handle.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long a normal stop waits for its capture thread before keeping the handle for later.
pub(crate) const JOIN_BOUND: Duration = Duration::from_secs(2);

/// How long a **start that already exceeded its start bound** gets to notice the stop flag before
/// its handle is kept. A reap grace, not a success criterion: a worker that returns within it is
/// joined normally, one that does not is counted.
pub(crate) const CANCEL_GRACE: Duration = Duration::from_millis(250);

struct StuckCapture {
    label: String,
    since: Instant,
    thread: JoinHandle<()>,
}

/// Threads whose worker did not end inside its bound. Never dropped without a join; see the module
/// docs for why the list is not capped.
static STUCK: Mutex<Vec<StuckCapture>> = Mutex::new(Vec::new());

/// Monotonic count of capture threads ever kept as stuck.
static STUCK_TOTAL: AtomicU64 = AtomicU64::new(0);

fn lock() -> std::sync::MutexGuard<'static, Vec<StuckCapture>> {
    STUCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits up to `bound` for `thread` to finish, then joins it and returns `true`.
///
/// If it is still running at the bound, the handle is moved into the registry (never dropped),
/// `stuck_captures()` is incremented and `false` is returned. Finished handles kept by earlier calls
/// are reaped first, so a driver that eventually returned does not keep a handle alive.
pub(crate) fn reap_or_keep(
    label: impl Into<String>,
    thread: JoinHandle<()>,
    bound: Duration,
) -> bool {
    reap_stuck_captures();
    let deadline = Instant::now() + bound;
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            keep(label.into(), thread, bound);
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = thread.join();
    true
}

fn keep(label: String, thread: JoinHandle<()>, bound: Duration) {
    let total = STUCK_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
    let held = {
        let mut stuck = lock();
        stuck.push(StuckCapture {
            label: label.clone(),
            since: Instant::now(),
            thread,
        });
        stuck.len()
    };
    log::warn!(
        "capture thread {label} did not end within {bound:?}; keeping it for later reaping \
         ({held} stuck capture thread(s), {total} since start)"
    );
}

/// Joins every kept thread that has finished since it was recorded. Returns how many were reaped.
///
/// Non-blocking: a still-running thread is left in the registry. This is the call a harness (or a
/// periodic engine task) can make; plain source creation already calls it, so a driver that returns
/// after a timeout is cleaned up on the next source start.
pub fn reap_stuck_captures() -> usize {
    let mut stuck = lock();
    let mut reaped = 0;
    let mut i = 0;
    while i < stuck.len() {
        if stuck[i].thread.is_finished() {
            let entry = stuck.swap_remove(i);
            let _ = entry.thread.join();
            log::info!(
                "reaped stuck capture {} after {:?}",
                entry.label,
                entry.since.elapsed()
            );
            reaped += 1;
        } else {
            i += 1;
        }
    }
    reaped
}

/// Capture threads ever kept because they outlived their bound (monotonic).
pub fn stuck_captures() -> u64 {
    STUCK_TOTAL.load(Ordering::Relaxed)
}

/// Capture threads the registry still holds (not ended, or ended but not reaped yet).
pub fn stuck_capture_threads() -> usize {
    lock().len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// The registry is process-wide; these tests must not interleave.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[cfg(windows)]
    fn process_threads() -> u32 {
        #[repr(C)]
        struct Entry {
            size: u32,
            usage: u32,
            id: u32,
            owner: u32,
            base_pri: i32,
            delta_pri: i32,
            flags: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcessId() -> u32;
            fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
            fn Thread32First(snapshot: isize, entry: *mut Entry) -> i32;
            fn Thread32Next(snapshot: isize, entry: *mut Entry) -> i32;
            fn CloseHandle(handle: isize) -> i32;
        }
        const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
        // SAFETY: the snapshot is closed before returning and each entry is size-initialised.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            assert!(snapshot != -1, "CreateToolhelp32Snapshot failed");
            let pid = GetCurrentProcessId();
            let mut entry = Entry {
                size: std::mem::size_of::<Entry>() as u32,
                usage: 0,
                id: 0,
                owner: 0,
                base_pri: 0,
                delta_pri: 0,
                flags: 0,
            };
            let mut count = 0u32;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.owner == pid {
                    count += 1;
                }
                entry.size = std::mem::size_of::<Entry>() as u32;
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            let _ = CloseHandle(snapshot);
            count
        }
    }

    #[cfg(not(windows))]
    fn process_threads() -> u32 {
        0
    }

    /// A worker that blocks past its start bound is kept (and counted), then released and reaped:
    /// the thread count returns to baseline and the registry empties. Fifty cycles are the shape the
    /// audit asks for; the worker here is a fake that blocks on a channel instead of a driver.
    #[test]
    fn a_start_past_its_bound_is_kept_then_reaped() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // A GPU/media test running alongside would add driver threads to the process-wide count.
        let _gpu = crate::gpu_test_lock::serial();
        reap_stuck_captures();
        let threads_before = process_threads();
        let total_before = stuck_captures();

        for _ in 0..50 {
            let (release, blocked) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let _ = blocked.recv();
            });
            let kept = reap_or_keep("fake capture", worker, Duration::from_millis(20));
            assert!(!kept, "the fake worker must be past its bound");
            assert!(
                stuck_capture_threads() >= 1,
                "a stuck worker must be reported, not detached"
            );
            // Let it finish and reap on the next call (the normal trigger is a source start).
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while stuck_capture_threads() > 0 && Instant::now() < deadline {
                reap_stuck_captures();
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        assert_eq!(stuck_capture_threads(), 0, "every released fake was reaped");
        assert_eq!(
            stuck_captures(),
            total_before + 50,
            "each cycle is counted once"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_threads() > threads_before + 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            process_threads() <= threads_before + 2,
            "threads before {threads_before}, after {}",
            process_threads()
        );
    }

    /// A worker that never ends stays in the registry and is visible through both counters; it is
    /// not silently detached. The test then releases it so the suite does not leak on purpose.
    #[test]
    fn a_worker_that_does_not_end_stays_reported() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reap_stuck_captures();
        let total_before = stuck_captures();
        let (release, blocked) = mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = blocked.recv();
        });
        assert!(!reap_or_keep(
            "never-ending fake",
            worker,
            Duration::from_millis(20)
        ));
        assert_eq!(stuck_capture_threads(), 1);
        assert_eq!(stuck_captures(), total_before + 1);
        // It is still running: a reap must not block on it or remove it.
        assert_eq!(reap_stuck_captures(), 0);
        assert_eq!(stuck_capture_threads(), 1);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while stuck_capture_threads() > 0 && Instant::now() < deadline {
            reap_stuck_captures();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(stuck_capture_threads(), 0);
    }
}
