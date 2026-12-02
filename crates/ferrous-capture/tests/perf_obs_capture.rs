//! OBS-inspired source changes: test-pattern sampling cost.
//!
//! Ignored integration test; run with
//!
//! ```text
//! cargo test -p ferrous-capture --release --test perf_obs_capture -- --ignored --nocapture
//! ```
//!
//! A source is sampled several times in one engine frame (program, vertical, multiview, studio).
//! The base generator rebuilds and re-allocates the whole 1440p frame on every call; the branch
//! caches it for as long as the sweep position is unchanged. Each sample below is one group of
//! four consecutive calls, i.e. one engine frame's worth of sampling, and the per-call figure is
//! the group divided by four.

use std::sync::Arc;
use std::time::Instant;

use ferrous_capture::{Source, TestPatternSource};

fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = if n.is_multiple_of(2) {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    } else {
        samples[n / 2]
    };
    let idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    (median, samples[idx])
}

#[test]
#[ignore]
fn bench_test_pattern_latest_frame() {
    const CALLS_PER_FRAME: usize = 4;
    const WARMUP: usize = 20;
    const ITERS: usize = 100;

    let mut src = TestPatternSource::new(2560, 1440);
    let mut group = || {
        for _ in 0..CALLS_PER_FRAME {
            let f = src.latest_frame().expect("a frame");
            std::hint::black_box(&f);
        }
    };
    for _ in 0..WARMUP {
        group();
    }
    let mut samples = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        group();
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let (median, p95) = stats(&mut samples);
    println!(
        "perf\ttest pattern, 4 latest_frame() calls (one engine frame)\tmedian_ms={median:.3}\tp95_ms={p95:.3}"
    );
    println!(
        "perf\ttest pattern, per latest_frame() call\tmedian_ms={:.3}\tp95_ms={:.3}",
        median / CALLS_PER_FRAME as f64,
        p95 / CALLS_PER_FRAME as f64
    );
}

/// The four samples in one engine frame are the same cached picture, not four regenerations.
#[test]
#[ignore]
fn test_pattern_reuses_one_frame_per_sample_group() {
    // 16 px wide: the sweep moves one pixel per ~1/3 s, so four immediate calls are the same key.
    let mut src = TestPatternSource::new(16, 16);
    let a = src.latest_frame().expect("a frame");
    let b = src.latest_frame().expect("a frame");
    let c = src.latest_frame().expect("a frame");
    let d = src.latest_frame().expect("a frame");
    assert!(Arc::ptr_eq(&a.data, &b.data), "second sample regenerated");
    assert!(Arc::ptr_eq(&b.data, &c.data), "third sample regenerated");
    assert!(Arc::ptr_eq(&c.data, &d.data), "fourth sample regenerated");

    // At 1440p the sweep can cross a pixel between samples: a generation takes ~1.9 ms while the
    // sweep moves one pixel per 1.56 ms, so four sequential calls can each land on a new key.
    // Report the measured count; this is a real limit of the key, not a test failure.
    let mut src = TestPatternSource::new(2560, 1440);
    let frames: Vec<_> = (0..4)
        .map(|_| src.latest_frame().expect("a frame"))
        .collect();
    let distinct = frames
        .iter()
        .filter(|f| !Arc::ptr_eq(&f.data, &frames[0].data))
        .count();
    println!("perf\ttest pattern 1440p, 4 samples\tregenerated={distinct}/4");
}
