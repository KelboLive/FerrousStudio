//! Cold/warm scan timing for a folder of VST3 bundles (evidence for the scan cache).
//!
//! ```text
//! cargo run --release -p ferrous-vst3 --example scan_bench -- "C:\Program Files\Common Files\VST3" [runs]
//! ```
//!
//! The first run removes the cache file (cold: every bundle is loaded), the rest reuse it (warm:
//! unchanged bundles are published without loading). A temporary cache file is used so the
//! user's own cache is left alone.

use std::path::PathBuf;

use ferrous_vst3::scan::{scan_dirs, ScanOptions};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("usage: scan_bench <plugin-folder> [warm-runs]");
        std::process::exit(2);
    };
    let runs: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(5);
    let cache_path = std::env::temp_dir().join(format!(
        "ferrous-vst3-scan-bench-{}.cache.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&cache_path);
    let dirs = [dir];
    println!("folder: {}", dirs[0].display());

    for run in 0..=runs {
        let cold = run == 0;
        let options = ScanOptions::with_cache_path(&cache_path);
        let report = scan_dirs(&dirs, &options, &|| false, &mut |_| {});
        println!(
            "{:<4} {:>8.2} ms  bundles={} plugins={} cached={} loaded={} failed={} pruned={}",
            if cold { "cold" } else { "warm" },
            report.elapsed.as_secs_f64() * 1000.0,
            report.bundles,
            report.classes.len(),
            report.cached,
            report.loaded,
            report.errors.len(),
            report.pruned
        );
        if cold {
            println!(
                "     cache file: {} bytes at {}",
                std::fs::metadata(&cache_path).map(|m| m.len()).unwrap_or(0),
                cache_path.display()
            );
        }
        if cold {
            // The next run must be warm: the cache was written by this one.
            assert!(cache_path.is_file(), "the cold scan wrote no cache");
        }
    }
    let _ = std::fs::remove_file(&cache_path);
}
