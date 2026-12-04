//! The cache-aware scan entry point: cold/warm counts, progress, cancellation and the JSON
//! shape the Qt panel reads. Uses the workspace's real test plugin.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use ferrous_vst3_ffi::*;

fn test_library() -> PathBuf {
    static LIB: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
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

fn make_bundle(root: &Path, name: &str) -> PathBuf {
    let (arch, ext) = if cfg!(windows) {
        ("x86_64-win", "vst3")
    } else if cfg!(target_arch = "aarch64") {
        ("aarch64-linux", "so")
    } else {
        ("x86_64-linux", "so")
    };
    let bundle = root.join(format!("{name}.vst3"));
    let dir = bundle.join("Contents").join(arch);
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join(format!("{name}.{ext}"));
    let tmp = dir.join("copying.tmp");
    std::fs::copy(test_library(), &tmp).unwrap();
    std::fs::rename(&tmp, &dest).unwrap();
    bundle
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ferrous-vst3-ffi-scan-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn take(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string();
    unsafe { ferrous_vst3_string_free(p) };
    s
}

#[derive(Default)]
struct Progress {
    calls: AtomicUsize,
    scanned: AtomicUsize,
    total: AtomicUsize,
}

unsafe extern "C" fn on_progress(user: *mut c_void, scanned: u32, total: u32) {
    // SAFETY: the caller keeps `Progress` alive for the call and the scan is synchronous.
    let p = unsafe { &*(user as *const Progress) };
    p.calls.fetch_add(1, Ordering::SeqCst);
    p.scanned.store(scanned as usize, Ordering::SeqCst);
    p.total.store(total as usize, Ordering::SeqCst);
}

/// Stops the scan after `limit` polls (checked before each bundle).
#[derive(Default)]
struct Cancel {
    polls: AtomicUsize,
    limit: usize,
}

unsafe extern "C" fn cancel_after(user: *mut c_void) -> i32 {
    // SAFETY: as `on_progress`.
    let c = unsafe { &*(user as *const Cancel) };
    i32::from(c.polls.fetch_add(1, Ordering::SeqCst) >= c.limit)
}

struct ScanCall {
    code: FerrousVst3Code,
    json: serde_json::Value,
}

fn scan_ex(
    dirs: &[PathBuf],
    cache: &Path,
    use_cache: bool,
    progress: Option<&Progress>,
    cancel: Option<&Cancel>,
) -> ScanCall {
    let paths = CString::new(serde_json::to_string(dirs).unwrap()).unwrap();
    let cache = CString::new(cache.to_str().unwrap()).unwrap();
    let mut out = ptr::null_mut();
    let code = unsafe {
        ferrous_vst3_scan_ex_json(
            paths.as_ptr(),
            cache.as_ptr(),
            i32::from(use_cache),
            progress.map(|_| on_progress as unsafe extern "C" fn(*mut c_void, u32, u32)),
            progress.map_or(ptr::null_mut(), |p| p as *const Progress as *mut c_void),
            cancel.map(|_| cancel_after as unsafe extern "C" fn(*mut c_void) -> i32),
            cancel.map_or(ptr::null_mut(), |c| c as *const Cancel as *mut c_void),
            &mut out,
        )
    };
    let json = if out.is_null() {
        serde_json::Value::Null
    } else {
        serde_json::from_str(&take(out)).unwrap()
    };
    ScanCall { code, json }
}

#[test]
fn cold_then_warm_scan_reports_cached_and_loaded() {
    let root = temp("counts");
    let cache = root.join("vst3.cache.json");
    let plugins = root.join("plugins");
    make_bundle(&plugins, "GainA");

    let progress = Progress::default();
    let cold = scan_ex(
        std::slice::from_ref(&plugins),
        &cache,
        true,
        Some(&progress),
        None,
    );
    assert_eq!(cold.code, FERROUS_VST3_OK);
    assert_eq!(cold.json["plugins"].as_array().unwrap().len(), 1);
    assert_eq!(cold.json["cached"], 0);
    assert_eq!(cold.json["loaded"], 1);
    assert_eq!(cold.json["total"], 1);
    assert_eq!(cold.json["cancelled"], false);
    assert!(cold.json["elapsed_ms"].as_f64().unwrap() >= 0.0);
    assert!(cold.json["plugins"][0]["has_editor"].is_null());
    assert_eq!(
        progress.calls.load(Ordering::SeqCst),
        2,
        "start and one bundle"
    );
    assert_eq!(progress.total.load(Ordering::SeqCst), 1);
    assert_eq!(progress.scanned.load(Ordering::SeqCst), 1);

    let warm = scan_ex(std::slice::from_ref(&plugins), &cache, true, None, None);
    assert_eq!(warm.code, FERROUS_VST3_OK);
    assert_eq!(warm.json["cached"], 1);
    assert_eq!(warm.json["loaded"], 0);
    assert_eq!(warm.json["plugins"], cold.json["plugins"]);

    let forced = scan_ex(std::slice::from_ref(&plugins), &cache, false, None, None);
    assert_eq!(forced.code, FERROUS_VST3_OK);
    assert_eq!(forced.json["cached"], 0);
    assert_eq!(forced.json["loaded"], 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_returns_partial_results_and_the_next_scan_resumes() {
    let root = temp("cancel");
    let cache = root.join("vst3.cache.json");
    let first = root.join("first");
    let second = root.join("second");
    make_bundle(&first, "GainA");
    make_bundle(&second, "GainB");
    let dirs = [first, second];

    let cancel = Cancel {
        polls: AtomicUsize::new(0),
        limit: 1,
    };
    let progress = Progress::default();
    let partial = scan_ex(&dirs, &cache, true, Some(&progress), Some(&cancel));
    assert_eq!(partial.code, FERROUS_VST3_OK);
    assert_eq!(partial.json["cancelled"], true);
    assert_eq!(partial.json["total"], 2);
    assert_eq!(partial.json["plugins"].as_array().unwrap().len(), 1);
    assert_eq!(partial.json["cached"], 0);
    assert_eq!(partial.json["loaded"], 1);

    let resumed = scan_ex(&dirs, &cache, true, None, None);
    assert_eq!(resumed.code, FERROUS_VST3_OK);
    assert_eq!(resumed.json["cancelled"], false);
    assert_eq!(resumed.json["plugins"].as_array().unwrap().len(), 2);
    assert_eq!(
        resumed.json["cached"], 1,
        "the bundle done before cancelling"
    );
    assert_eq!(resumed.json["loaded"], 1);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scan_ex_rejects_a_bad_cache_path() {
    let empty = CString::new("").unwrap();
    let mut out = ptr::null_mut();
    let code = unsafe {
        ferrous_vst3_scan_ex_json(
            ptr::null(),
            empty.as_ptr(),
            1,
            None,
            ptr::null_mut(),
            None,
            ptr::null_mut(),
            &mut out,
        )
    };
    assert_eq!(code, FERROUS_VST3_E_INVALID);
    assert!(out.is_null());
    let err = ferrous_vst3_last_error();
    assert!(!err.is_null());
    let _ = take(err);
}

#[test]
fn plain_scan_json_still_works_and_reports_the_new_fields() {
    let root = temp("plain");
    let plugins = root.join("plugins");
    make_bundle(&plugins, "GainA");
    let paths = CString::new(serde_json::to_string(&[&plugins]).unwrap()).unwrap();
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_scan_json(paths.as_ptr(), &mut out) },
        FERROUS_VST3_OK
    );
    let json: serde_json::Value = serde_json::from_str(&take(out)).unwrap();
    assert_eq!(json["plugins"].as_array().unwrap().len(), 1);
    assert!(json["errors"].is_array());
    assert_eq!(
        json["cached"].as_u64().unwrap() + json["loaded"].as_u64().unwrap(),
        json["total"].as_u64().unwrap()
    );
    assert_eq!(json["cancelled"], false);
    let _ = std::fs::remove_dir_all(&root);
}
