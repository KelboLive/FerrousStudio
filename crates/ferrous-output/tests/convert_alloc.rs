//! What one converted frame costs the output thread: allocations (the audit's R8 instrument, in the
//! shape `render_bench` uses) and CPU time, at the sizes the recording path actually runs.
//!
//! `cargo test -p ferrous-output --release --test convert_alloc -- --ignored --nocapture --test-threads=1`
//!
//! The checksums printed here are the converter's output for a fixed picture, so a "before" and an
//! "after" run can be compared byte for byte as well as by cost.

use std::alloc::{GlobalAlloc, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use ferrous_output::convert::{Converter, YuvLayout};

/// One relaxed add per allocation while `COUNTING` is set, so the counter costs nothing measurable
/// next to the allocator itself (the same shape as `render_bench`'s `CountingAlloc`).
struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
/// `Vec::resize(len, 0)` on a fresh buffer asks for zeroed memory, which is the zeroing half of the
/// cost the scratch reuse is meant to remove; counted apart so the two are visible.
static ALLOC_ZEROED: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);

// SAFETY: every method forwards to `System` unchanged; the counters are relaxed adds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_ZEROED.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new: usize) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(new.saturating_sub(layout.size()) as u64, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn take() -> (u64, u64, u64) {
    (
        ALLOCS.swap(0, Ordering::Relaxed),
        ALLOC_ZEROED.swap(0, Ordering::Relaxed),
        BYTES.swap(0, Ordering::Relaxed),
    )
}

/// A deterministic picture with detail at a few scales: the same bytes every run, on every build.
fn pattern(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for i in 0..w * h {
        let (x, y) = (i % w, i / w);
        v.extend_from_slice(&[
            (x * 3 + y) as u8,
            (y * 5 + (x >> 3)) as u8,
            ((x ^ y) * 7) as u8,
            255,
        ]);
    }
    v
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a: stable across builds, and any single changed byte changes the number.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// CPU this process burned, from `GetProcessTimes`: user + kernel across all threads. Unlike wall
/// time it does not count the machine running someone else's build, so the converter's own cost is
/// still readable on a loaded box.
mod process_cpu {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            process: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    fn units(f: &FileTime) -> u64 {
        (u64::from(f.high) << 32) | u64::from(f.low)
    }

    /// Milliseconds of CPU used by this process so far (100 ns units / 10_000).
    pub fn ms() -> f64 {
        let (mut c, mut e, mut k, mut u) = Default::default();
        // SAFETY: the handle is this process, and the four pointers are to live `FileTime`s.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        assert_ne!(ok, 0, "GetProcessTimes failed");
        (units(&k) + units(&u)) as f64 / 10_000.0
    }
}

#[test]
#[ignore = "perf measurement; run with --ignored --nocapture --test-threads=1"]
fn convert_cost_per_frame() {
    let cases = [
        (1920u32, 1080u32, 1920u32, 1080u32, YuvLayout::Nv12),
        (1920, 1080, 1280, 720, YuvLayout::Nv12),
        (3840, 2160, 3840, 2160, YuvLayout::Nv12),
        (3840, 2160, 1920, 1080, YuvLayout::Nv12),
        (1920, 1080, 1280, 720, YuvLayout::I420),
        (3840, 2160, 1920, 1080, YuvLayout::I420),
    ];
    println!(
        "case\tchecksum\tcpu_median_ms\tcpu_min_ms\tallocs/frame\talloc_bytes/frame\tzeroed/frame"
    );
    for (w, h, ow, oh, layout) in cases {
        let src = pattern(w, h);
        let c = Converter::new((w, h), (ow, oh), layout);
        let mut out = Vec::new();
        // Warm up: the rayon pool, the output buffer and (after the change) each worker's scratch.
        for _ in 0..5 {
            c.convert(&src, &mut out);
        }
        let sum = checksum(&out);

        // Allocations for one frame, with the output buffer reused as the output thread reuses it.
        COUNTING.store(true, Ordering::Relaxed);
        let _ = take();
        let frames = 10;
        for _ in 0..frames {
            c.convert(&src, &mut out);
            std::hint::black_box(&out);
        }
        let (allocs, zeroed, bytes) = take();
        COUNTING.store(false, Ordering::Relaxed);

        // CPU: median and best of the first 30 wall-clock passes, plus the process's own CPU per
        // frame (all threads, unaffected by other builds on the machine) over 200 passes - the
        // 15.6 ms `GetProcessTimes` tick needs a window this long to resolve a 0.3 ms frame.
        let cpu0 = process_cpu::ms();
        let cpu_frames = 200;
        let mut t = Vec::with_capacity(30);
        for i in 0..cpu_frames {
            let s = Instant::now();
            c.convert(&src, &mut out);
            std::hint::black_box(&out);
            if i < 30 {
                t.push(s.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let cpu_ms = (process_cpu::ms() - cpu0) / cpu_frames as f64;
        let best = t.iter().copied().fold(f64::INFINITY, f64::min);
        println!(
            "{w}x{h}->{ow}x{oh} {layout:?}\t{sum:016x}\t{cpu_ms:.3}\t{:.3}\t{best:.3}\t{:.1}\t{:.1}\t{:.1}",
            median(t),
            allocs as f64 / frames as f64,
            bytes as f64 / frames as f64,
            zeroed as f64 / frames as f64,
        );
    }
}
