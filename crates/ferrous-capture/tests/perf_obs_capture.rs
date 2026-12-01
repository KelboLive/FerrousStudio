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

use std::time::Instant;

use ferrous_capture::{Source, TestPatternSource};

fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = if n % 2 == 0 {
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
