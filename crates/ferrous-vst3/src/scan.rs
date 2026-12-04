//! Incremental plugin scans: unchanged bundles come from the cache, changed ones are loaded,
//! removed ones are pruned, and the caller can watch progress and stop between bundles.
//!
//! The scan is deliberately single-threaded and one bundle at a time: loading a module is the
//! expensive part and a plugin that misbehaves can still take the process with it (the Qt shell
//! runs scans on a worker thread, the app in a helper process). Cancellation is checked *before*
//! each bundle, never inside a load: there is no safe way to interrupt `LoadLibrary`.
//!
//! A cancelled scan returns the bundles it finished (and writes the cache it built), so the next
//! scan resumes where it stopped instead of starting over.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::cache::{self, Cache, Stamp};
use crate::ClassInfo;

/// How a scan uses the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanOptions {
    /// Where the cache file lives. `None` = [`cache::default_path`] (the settings folder, or
    /// `FERROUS_VST3_CACHE`).
    pub cache_path: Option<PathBuf>,
    /// `false` loads every bundle (a forced rescan) and rewrites the cache from what loads.
    pub use_cache: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            cache_path: None,
            use_cache: true,
        }
    }
}

impl ScanOptions {
    /// A scan that caches to `path`.
    pub fn with_cache_path(path: impl Into<PathBuf>) -> Self {
        Self {
            cache_path: Some(path.into()),
            ..Self::default()
        }
    }

    /// The cache file this scan reads and writes.
    pub fn cache_path(&self) -> PathBuf {
        self.cache_path.clone().unwrap_or_else(cache::default_path)
    }
}

/// What a scan has done so far. `scanned`/`total` count bundles (the unit a load costs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanProgress {
    pub scanned: usize,
    pub total: usize,
    /// Of `scanned`, published from the cache without loading the module.
    pub cached: usize,
    /// Of `scanned`, read out of a module on this run.
    pub loaded: usize,
    pub cancelled: bool,
}

/// A bundle that did not load. Its classes are not published and it is not cached, so the next
/// scan tries again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScanIssue {
    pub path: PathBuf,
    pub message: String,
}

/// What one scan did. The Qt panel renders the classes; the counts are the evidence that a warm
/// scan did not load anything.
#[derive(Clone, Debug)]
pub struct ScanReport {
    /// Every effect found, in folder order (cached and loaded alike).
    pub classes: Vec<ClassInfo>,
    pub errors: Vec<ScanIssue>,
    /// Bundles found under the scanned folders (the progress total).
    pub bundles: usize,
    /// Bundles published from the cache, without loading.
    pub cached: usize,
    /// Bundles loaded on this run.
    pub loaded: usize,
    /// Cache entries dropped because their bundle is gone.
    pub pruned: usize,
    /// `true` when the caller stopped the scan early: `classes` is a prefix of a full scan.
    pub cancelled: bool,
    pub elapsed: Duration,
}

impl ScanReport {
    /// The one line the scan is measured by, e.g.
    /// `[vst3] scan: 12 found in 12 bundles (12 cached, 0 loaded, 0 failed, 0 pruned) in 0.3 ms`.
    pub fn evidence_line(&self) -> String {
        format!(
            "[vst3] scan: {} found in {} bundles ({} cached, {} loaded, {} failed, {} pruned){} in {:.1} ms",
            self.classes.len(),
            self.bundles,
            self.cached,
            self.loaded,
            self.errors.len(),
            self.pruned,
            if self.cancelled { ", cancelled" } else { "" },
            self.elapsed.as_secs_f64() * 1000.0
        )
    }
}

/// Scans `dirs` incrementally.
///
/// `should_cancel` is polled before each bundle; when it returns `true` the scan stops with what
/// it has. `on_progress` is called once before the first bundle (`scanned == 0`) and after each
/// one, and once more (with `cancelled`) after the loop stops early. Both run on the calling
/// thread.
pub fn scan_dirs(
    dirs: &[PathBuf],
    options: &ScanOptions,
    should_cancel: &dyn Fn() -> bool,
    on_progress: &mut dyn FnMut(&ScanProgress),
) -> ScanReport {
    let began = Instant::now();
    let bundles = crate::find_bundles(dirs);
    let total = bundles.len();
    let cache_path = options.cache_path();
    // Even a forced scan reads the cache: failures then drop stale entries and pruning follows
    // the folders. Only `use_cache` decides whether a hit is published without loading.
    let mut cache = Cache::load(&cache_path);
    let mut report = ScanReport {
        classes: Vec::new(),
        errors: Vec::new(),
        bundles: total,
        cached: 0,
        loaded: 0,
        pruned: 0,
        cancelled: false,
        elapsed: Duration::ZERO,
    };
    let mut progress = ScanProgress {
        total,
        ..ScanProgress::default()
    };
    on_progress(&progress);

    for (index, bundle) in bundles.iter().enumerate() {
        // Only between bundles: interrupting a load is not safe.
        if should_cancel() {
            report.cancelled = true;
            progress.cancelled = true;
            on_progress(&progress);
            break;
        }
        let stamp = Stamp::of_bundle(bundle);
        let hit = match (options.use_cache, stamp) {
            (true, Some(stamp)) => cache.get(bundle, stamp).map(<[ClassInfo]>::to_vec),
            _ => None,
        };
        match hit {
            // Warm: the cache says what this exact binary held, so its classes are published
            // without loading it. The module loads on first `Plugin::load`.
            Some(classes) => {
                report.cached += 1;
                report.classes.extend(classes);
            }
            None => {
                // A plugin that panics while loading must not abort the scan.
                let scanned =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::scan(bundle)));
                match scanned {
                    Ok(Ok(classes)) => {
                        report.loaded += 1;
                        match stamp {
                            // Only a bundle that actually loaded is remembered. Publish the stored
                            // copy: `put` keeps editor hints learned by an earlier load.
                            Some(stamp) if !classes.is_empty() => {
                                cache.put(bundle, stamp, classes);
                                if let Some(stored) = cache.get(bundle, stamp) {
                                    report.classes.extend_from_slice(stored);
                                }
                            }
                            _ => {
                                report.classes.extend(classes);
                                cache.forget(bundle);
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        report.errors.push(ScanIssue {
                            path: bundle.clone(),
                            message: format!("{e:#}"),
                        });
                        cache.forget(bundle);
                    }
                    Err(_) => {
                        report.errors.push(ScanIssue {
                            path: bundle.clone(),
                            message: "panic while scanning".into(),
                        });
                        cache.forget(bundle);
                    }
                }
            }
        }
        progress.scanned = index + 1;
        progress.cached = report.cached;
        progress.loaded = report.loaded;
        on_progress(&progress);
    }

    // A cancelled scan did not look at the rest of the folders, so nothing may be pruned (a
    // bundle past the stopping point would otherwise lose its entry).
    if !report.cancelled {
        report.pruned = cache.retain_under(dirs);
    }
    if options.use_cache && cache.is_dirty() {
        // Also on cancel: what was learned is what the next scan resumes from. A fully warm scan
        // changes nothing and does not touch the file.
        cache.save(&cache_path);
    }
    report.elapsed = began.elapsed();
    log::info!("{}", report.evidence_line());
    report
}

/// Convenience form for callers that do not cancel and do not watch progress.
pub fn scan_dirs_simple(dirs: &[PathBuf], options: &ScanOptions) -> ScanReport {
    scan_dirs(dirs, options, &|| false, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_reports_total_before_any_bundle() {
        let dir = std::env::temp_dir().join(format!("ferrous-vst3-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut seen = Vec::new();
        let report = scan_dirs(
            std::slice::from_ref(&dir),
            &ScanOptions::with_cache_path(dir.join("cache.json")),
            &|| false,
            &mut |p| seen.push(*p),
        );
        assert_eq!(report.bundles, 0);
        assert_eq!(seen, vec![ScanProgress::default()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_before_the_first_bundle_returns_nothing() {
        let dir =
            std::env::temp_dir().join(format!("ferrous-vst3-cancel-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("A.vst3")).unwrap();
        let mut seen = Vec::new();
        let report = scan_dirs(
            std::slice::from_ref(&dir),
            &ScanOptions::with_cache_path(dir.join("cache.json")),
            &|| true,
            &mut |p| seen.push(*p),
        );
        assert!(report.cancelled);
        assert!(report.classes.is_empty());
        assert_eq!(report.bundles, 1);
        assert_eq!(seen.len(), 2, "start and cancelled progress");
        assert!(seen[1].cancelled && seen[1].scanned == 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
