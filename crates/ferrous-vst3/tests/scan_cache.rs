//! Incremental scan tests against the workspace's real test plugin: cold scan caches, a warm
//! scan loads nothing, a changed bundle is re-read, a removed one is pruned, a corrupt cache is
//! ignored, failed loads are never cached, and cancelling mid-scan resumes where it stopped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use ferrous_vst3::cache::{self, Cache, Stamp};
use ferrous_vst3::scan::{scan_dirs, ScanOptions, ScanProgress};

/// The built test plugin's library, built once per test binary (tests run in parallel).
fn test_library() -> PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let status = std::process::Command::new(env!("CARGO"))
            .current_dir(&root)
            .args(["build", "-q", "-p", "vst3-test-gain"])
            .status()
            .unwrap();
        assert!(status.success());
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or(root.join("target"));
        let lib = if cfg!(windows) {
            "vst3_test_gain.dll"
        } else {
            "libvst3_test_gain.so"
        };
        target.join("debug").join(lib)
    })
    .clone()
}

fn arch_dir() -> &'static str {
    if cfg!(windows) {
        "x86_64-win"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-linux"
    } else {
        "x86_64-linux"
    }
}

fn payload_ext() -> &'static str {
    if cfg!(windows) {
        "vst3"
    } else {
        "so"
    }
}

/// A `.vst3` bundle named `name` holding a copy of the test plugin.
fn make_bundle(root: &Path, name: &str) -> PathBuf {
    let bundle = root.join(format!("{name}.vst3"));
    let dir = bundle.join("Contents").join(arch_dir());
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join(format!("{name}.{}", payload_ext()));
    let tmp = dir.join("copying.tmp");
    std::fs::copy(test_library(), &tmp).unwrap();
    std::fs::rename(&tmp, &dest).unwrap();
    bundle
}

/// Replaces a bundle's payload with an identical copy (new write time, same size): what
/// reinstalling a plugin does to the cache key. (`fs::copy` preserves timestamps, so the first
/// byte is rewritten with its own value, which moves the write time and changes nothing else.)
fn touch_payload(bundle: &Path) {
    use std::io::Write as _;
    std::thread::sleep(Duration::from_millis(30));
    let binary = ferrous_vst3::module_binary(bundle).unwrap();
    let first = std::fs::read(&binary).unwrap()[0];
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(&binary)
        .unwrap();
    file.write_all(&[first]).unwrap();
    file.sync_all().unwrap();
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrous-vst3-scan-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn scan(root: &Path, options: &ScanOptions) -> ferrous_vst3::ScanReport {
    let dirs = [root.to_path_buf()];
    scan_dirs(&dirs, options, &|| false, &mut |_| {})
}

#[test]
fn cold_scan_caches_and_warm_scan_does_not_load() {
    let root = temp("cold-warm");
    let cache_path = root.join("vst3.cache.json");
    make_bundle(&root, "GainA");
    make_bundle(&root, "GainB");
    let options = ScanOptions::with_cache_path(&cache_path);

    let cold = scan(&root, &options);
    assert_eq!(cold.bundles, 2);
    assert_eq!(
        (cold.cached, cold.loaded),
        (0, 2),
        "{}",
        cold.evidence_line()
    );
    assert_eq!(cold.classes.len(), 2);
    assert!(cold.errors.is_empty(), "{:?}", cold.errors);
    assert!(cache_path.is_file(), "the cold scan wrote the cache");
    assert!(cold.classes.iter().all(|c| c.has_editor.is_none()));

    let warm = scan(&root, &options);
    assert_eq!(
        (warm.cached, warm.loaded),
        (2, 0),
        "{}",
        warm.evidence_line()
    );
    assert_eq!(warm.classes, cold.classes, "a cached publish is identical");
    assert!(warm.errors.is_empty());
    assert_eq!(warm.pruned, 0);
    assert_eq!(Cache::load(&cache_path).len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn forced_rescan_loads_every_bundle_again() {
    let root = temp("forced");
    let cache_path = root.join("vst3.cache.json");
    make_bundle(&root, "GainA");
    let options = ScanOptions::with_cache_path(&cache_path);
    let cold = scan(&root, &options);
    assert_eq!((cold.cached, cold.loaded), (0, 1));

    let forced = scan(
        &root,
        &ScanOptions {
            use_cache: false,
            cache_path: Some(cache_path.clone()),
        },
    );
    assert_eq!((forced.cached, forced.loaded), (0, 1));
    assert_eq!(forced.classes, cold.classes);
    // The forced scan still refreshes the cache, so the next normal scan is warm.
    assert_eq!(scan(&root, &options).cached, 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn changed_bundle_is_re_read() {
    let root = temp("changed");
    let cache_path = root.join("vst3.cache.json");
    let bundle = make_bundle(&root, "GainA");
    let options = ScanOptions::with_cache_path(&cache_path);
    assert_eq!(scan(&root, &options).loaded, 1);

    let old_stamp = Stamp::of_bundle(&bundle).unwrap();
    touch_payload(&bundle);
    let new_stamp = Stamp::of_bundle(&bundle).unwrap();
    assert_ne!(old_stamp, new_stamp, "the write time moved");

    let warm = scan(&root, &options);
    assert_eq!(
        (warm.cached, warm.loaded),
        (0, 1),
        "a changed bundle is loaded, not served from the cache"
    );
    assert_eq!(warm.classes.len(), 1);
    let cache = Cache::load(&cache_path);
    assert!(cache.get(&bundle, old_stamp).is_none());
    assert!(cache.get(&bundle, new_stamp).is_some());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn removed_bundle_is_pruned() {
    let root = temp("removed");
    let cache_path = root.join("vst3.cache.json");
    make_bundle(&root, "GainA");
    let gone = make_bundle(&root, "GainB");
    let options = ScanOptions::with_cache_path(&cache_path);
    assert_eq!(scan(&root, &options).loaded, 2);

    std::fs::remove_dir_all(&gone).unwrap();
    let warm = scan(&root, &options);
    assert_eq!(warm.bundles, 1);
    assert_eq!((warm.cached, warm.loaded), (1, 0));
    assert_eq!(warm.classes.len(), 1);
    assert_eq!(warm.pruned, 1);
    let cache = Cache::load(&cache_path);
    assert_eq!(cache.len(), 1);
    assert!(cache
        .get(
            &gone,
            Stamp {
                size: 1,
                mtime_ns: 1
            }
        )
        .is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_or_foreign_cache_is_ignored_and_rewritten() {
    let root = temp("corrupt");
    let cache_path = root.join("vst3.cache.json");
    make_bundle(&root, "GainA");
    make_bundle(&root, "GainB");
    let options = ScanOptions::with_cache_path(&cache_path);

    std::fs::write(&cache_path, b"this is not a cache").unwrap();
    let cold = scan(&root, &options);
    assert_eq!((cold.cached, cold.loaded), (0, 2));
    assert!(cold.errors.is_empty());
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
    assert_eq!(
        raw["version"], 1,
        "a corrupt file is replaced by a valid one"
    );

    std::fs::write(&cache_path, br#"{"version":0,"entries":[]}"#).unwrap();
    let foreign = scan(&root, &options);
    assert_eq!(
        (foreign.cached, foreign.loaded),
        (0, 2),
        "another version is ignored"
    );

    // A hand-edited file with one unreadable entry keeps the valid ones.
    let mut raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
    raw["entries"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "bundle": "C:/nowhere/Broken.vst3",
            "size": 1,
            "mtime_ns": 1,
            "classes": [{"path": "x", "cid": "zzz", "name": "", "vendor": "", "category": ""}]
        }));
    std::fs::write(&cache_path, serde_json::to_vec(&raw).unwrap()).unwrap();
    let warm = scan(&root, &options);
    assert_eq!(
        (warm.cached, warm.loaded),
        (2, 0),
        "{}",
        warm.evidence_line()
    );
    assert_eq!(warm.classes.len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failed_loads_are_never_cached() {
    let root = temp("failed");
    let cache_path = root.join("vst3.cache.json");
    // No payload at all.
    std::fs::create_dir_all(root.join("Empty.vst3").join("Contents")).unwrap();
    // A payload that is not a library.
    let broken = root.join("Broken.vst3").join("Contents").join(arch_dir());
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        broken.join(format!("Broken.{}", payload_ext())),
        b"not a plugin",
    )
    .unwrap();

    let options = ScanOptions::with_cache_path(&cache_path);
    let report = scan(&root, &options);
    assert_eq!(report.bundles, 2);
    assert_eq!((report.cached, report.loaded), (0, 0));
    assert_eq!(report.classes.len(), 0);
    assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
    assert!(report.errors.iter().all(|e| !e.message.is_empty()));
    assert!(
        !cache_path.exists(),
        "nothing loaded, so nothing may be remembered"
    );
    // The next scan tries both again instead of trusting a remembered failure.
    let again = scan(&root, &options);
    assert_eq!(again.errors.len(), 2);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_mid_scan_returns_partial_results_and_resumes() {
    let root = temp("cancel");
    let cache_path = root.join("vst3.cache.json");
    for name in ["GainA", "GainB", "GainC", "GainD"] {
        make_bundle(&root, name);
    }
    let options = ScanOptions::with_cache_path(&cache_path);

    let checks = AtomicUsize::new(0);
    let cancel = || checks.fetch_add(1, Ordering::SeqCst) >= 2;
    let mut seen: Vec<ScanProgress> = Vec::new();
    let first = scan_dirs(std::slice::from_ref(&root), &options, &cancel, &mut |p| {
        seen.push(*p)
    });
    assert!(first.cancelled);
    assert_eq!(first.bundles, 4);
    assert_eq!((first.cached, first.loaded), (0, 2));
    assert_eq!(
        first.classes.len(),
        2,
        "the bundles it finished are returned"
    );
    assert_eq!(seen[0].total, 4);
    assert_eq!(seen[0].scanned, 0);
    let last = seen.last().unwrap();
    assert!(last.cancelled);
    assert_eq!(last.scanned, 2);
    assert_eq!(
        Cache::load(&cache_path).len(),
        2,
        "the work done before cancelling is kept"
    );

    // Resuming is another scan: the two done are warm, the two left are loaded.
    let second = scan(&root, &options);
    assert!(!second.cancelled);
    assert_eq!((second.cached, second.loaded), (2, 2));
    assert_eq!(second.classes.len(), 4);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn editor_hint_is_learned_once_and_published_from_cache() {
    let root = temp("editor");
    let cache_path = root.join("vst3.cache.json");
    let bundle = make_bundle(&root, "GainA");
    let options = ScanOptions::with_cache_path(&cache_path);

    let cold = scan(&root, &options);
    assert_eq!(cold.classes.len(), 1);
    assert_eq!(cold.classes[0].has_editor, None, "a scan cannot know");
    let cid = cold.classes[0].cid.clone();

    assert!(cache::record_editor_at(&cache_path, &bundle, &cid, true));
    let warm = scan(&root, &options);
    assert_eq!(warm.cached, 1);
    assert_eq!(warm.classes[0].has_editor, Some(true));

    // Recording the same value again is a no-op (no rewrite), so loads stay cheap.
    assert!(!cache::record_editor_at(&cache_path, &bundle, &cid, true));

    // A forced rescan loads the bundle again, which cannot learn it; the cached hint survives.
    let forced = scan(
        &root,
        &ScanOptions {
            use_cache: false,
            cache_path: Some(cache_path.clone()),
        },
    );
    assert_eq!(forced.loaded, 1);
    assert_eq!(forced.classes[0].has_editor, Some(true));

    let _ = std::fs::remove_dir_all(&root);
}
