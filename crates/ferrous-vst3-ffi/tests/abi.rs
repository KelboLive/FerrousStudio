//! ABI tests against the workspace's real test VST3 plugin (a gain effect with no editor).

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::process::Command;
use std::ptr;

use ferrous_vst3_ffi::*;

fn bundle() -> PathBuf {
    static BUNDLE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUNDLE.get_or_init(build_bundle).clone()
}

fn build_bundle() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let st = Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(["build", "-q", "-p", "vst3-test-gain"])
        .status()
        .unwrap();
    assert!(st.success());
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or(root.join("target"));
    let (lib, arch, ext) = if cfg!(windows) {
        ("vst3_test_gain.dll", "x86_64-win", "vst3")
    } else {
        (
            "libvst3_test_gain.so",
            if cfg!(target_arch = "aarch64") {
                "aarch64-linux"
            } else {
                "x86_64-linux"
            },
            "so",
        )
    };
    let base = std::env::temp_dir().join(format!("ferrous-vst3-ffi-{}", std::process::id()));
    let b = base.join("Plugins").join("FerrousTestGain.vst3");
    let dir = b.join("Contents").join(arch);
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join(format!("FerrousTestGain.{ext}"));
    let tmp = dir.join("copying.tmp");
    std::fs::copy(target.join("debug").join(lib), &tmp).unwrap();
    std::fs::rename(&tmp, &dest).unwrap();
    b
}

fn take(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string();
    unsafe { ferrous_vst3_string_free(p) };
    s
}

fn last_error() -> Option<String> {
    let p = ferrous_vst3_last_error();
    (!p.is_null()).then(|| take(p))
}

fn scan() -> serde_json::Value {
    let dir = bundle().parent().unwrap().to_path_buf();
    let paths = CString::new(serde_json::to_string(&[dir]).unwrap()).unwrap();
    // A cache file of this test process's own, so the developer's real cache is untouched.
    let cache = std::env::temp_dir().join(format!(
        "ferrous-vst3-ffi-{}.cache.json",
        std::process::id()
    ));
    let cache = CString::new(cache.to_str().unwrap()).unwrap();
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe {
            ferrous_vst3_scan_ex_json(
                paths.as_ptr(),
                cache.as_ptr(),
                1,
                None,
                ptr::null_mut(),
                None,
                ptr::null_mut(),
                &mut out,
            )
        },
        FERROUS_VST3_OK
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn load() -> *mut FerrousVst3Plugin {
    let found = scan();
    let cid = found["plugins"][0]["cid"].as_str().unwrap().to_string();
    let path = CString::new(bundle().to_str().unwrap()).unwrap();
    let cid = CString::new(cid).unwrap();
    let mut plugin = ptr::null_mut();
    let code = unsafe {
        ferrous_vst3_plugin_load(
            path.as_ptr(),
            cid.as_ptr(),
            48_000.0,
            512,
            ptr::null(),
            &mut plugin,
        )
    };
    assert_eq!(code, FERROUS_VST3_OK, "{:?}", last_error());
    assert!(!plugin.is_null());
    plugin
}

#[test]
fn abi_version_and_version_string() {
    assert_eq!(ferrous_vst3_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_vst3_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-vst3-ffi "));
}

#[test]
fn scan_lists_the_test_plugin_and_reports_bad_bundles() {
    let found = scan();
    let plugins = found["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 1, "{found}");
    assert_eq!(plugins[0]["vendor"], "Ferrous Studio");
    assert_eq!(plugins[0]["cid"].as_str().unwrap().len(), 32);
    assert!(found["errors"].as_array().unwrap().is_empty());

    // A folder holding a broken bundle: reported, not fatal.
    let bad = std::env::temp_dir().join(format!("ferrous-vst3-ffi-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bad);
    std::fs::create_dir_all(bad.join("Broken.vst3").join("Contents")).unwrap();
    let paths = CString::new(serde_json::to_string(&[&bad]).unwrap()).unwrap();
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_scan_json(paths.as_ptr(), &mut out) },
        FERROUS_VST3_OK
    );
    let v: serde_json::Value = serde_json::from_str(&take(out)).unwrap();
    assert!(v["plugins"].as_array().unwrap().is_empty());
    assert_eq!(v["errors"].as_array().unwrap().len(), 1, "{v}");
}

#[test]
fn scan_rejects_bad_input_and_default_paths_work() {
    let mut out = ptr::null_mut();
    let bad = CString::new("{not an array").unwrap();
    assert_eq!(
        unsafe { ferrous_vst3_scan_json(bad.as_ptr(), &mut out) },
        FERROUS_VST3_E_INVALID
    );
    assert!(out.is_null());
    assert!(last_error().unwrap().contains("JSON array"));
    assert_eq!(
        unsafe { ferrous_vst3_scan_json(ptr::null(), ptr::null_mut()) },
        FERROUS_VST3_E_INVALID
    );
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_default_search_paths_json(&mut out) },
        FERROUS_VST3_OK
    );
    assert!(serde_json::from_str::<Vec<String>>(&take(out)).is_ok());
}

#[test]
fn load_failures_are_reported_not_fatal() {
    let mut plugin = ptr::null_mut();
    let path = CString::new("/no/such/Plugin.vst3").unwrap();
    let cid = CString::new("00000000000000000000000000000000").unwrap();
    let code = unsafe {
        ferrous_vst3_plugin_load(
            path.as_ptr(),
            cid.as_ptr(),
            48_000.0,
            512,
            ptr::null(),
            &mut plugin,
        )
    };
    assert_eq!(code, FERROUS_VST3_E_LOAD);
    assert!(plugin.is_null());
    assert!(last_error().is_some());
    let code = unsafe {
        ferrous_vst3_plugin_load(
            path.as_ptr(),
            cid.as_ptr(),
            0.0,
            512,
            ptr::null(),
            &mut plugin,
        )
    };
    assert_eq!(code, FERROUS_VST3_E_INVALID);
    let code = unsafe {
        ferrous_vst3_plugin_load(
            ptr::null(),
            cid.as_ptr(),
            48_000.0,
            512,
            ptr::null(),
            &mut plugin,
        )
    };
    assert_eq!(code, FERROUS_VST3_E_INVALID);
}

#[test]
fn parameters_read_write_and_state_round_trip() {
    let p = load();
    let mut name = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_plugin_name(p, &mut name) },
        FERROUS_VST3_OK
    );
    assert!(!take(name).is_empty());

    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_plugin_params_json(p, &mut out) },
        FERROUS_VST3_OK
    );
    let params: serde_json::Value = serde_json::from_str(&take(out)).unwrap();
    let list = params.as_array().unwrap();
    let titles: Vec<&str> = list.iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert!(
        titles.contains(&"Gain") && titles.contains(&"Invert Phase"),
        "{titles:?}"
    );
    let gain = list.iter().find(|x| x["name"] == "Gain").unwrap();
    let id = gain["id"].as_u64().unwrap() as u32;

    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_param(p, id, 0.25) },
        FERROUS_VST3_OK
    );
    let mut v = 0.0;
    let mut disp = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_plugin_get_param(p, id, &mut v, &mut disp) },
        FERROUS_VST3_OK
    );
    assert!((v - 0.25).abs() < 1e-9);
    assert!(!take(disp).is_empty());
    // Out-of-range values are clamped.
    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_param(p, id, 7.0) },
        FERROUS_VST3_OK
    );
    assert_eq!(
        unsafe { ferrous_vst3_plugin_get_param(p, id, &mut v, ptr::null_mut()) },
        FERROUS_VST3_OK
    );
    assert_eq!(v, 1.0);

    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_param(p, 9_999, 0.5) },
        FERROUS_VST3_E_NOT_FOUND
    );
    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_param(p, id, f64::NAN) },
        FERROUS_VST3_E_INVALID
    );

    // State saved here restores into a new instance.
    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_param(p, id, 0.4) },
        FERROUS_VST3_OK
    );
    let mut st = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_plugin_save_state(p, &mut st) },
        FERROUS_VST3_OK
    );
    let state = CString::new(take(st)).unwrap();
    unsafe { ferrous_vst3_plugin_destroy(p) };

    let found = scan();
    let cid = CString::new(found["plugins"][0]["cid"].as_str().unwrap()).unwrap();
    let path = CString::new(bundle().to_str().unwrap()).unwrap();
    let mut q = ptr::null_mut();
    let code = unsafe {
        ferrous_vst3_plugin_load(
            path.as_ptr(),
            cid.as_ptr(),
            48_000.0,
            512,
            state.as_ptr(),
            &mut q,
        )
    };
    assert_eq!(code, FERROUS_VST3_OK);
    assert_eq!(
        unsafe { ferrous_vst3_plugin_get_param(q, id, &mut v, ptr::null_mut()) },
        FERROUS_VST3_OK
    );
    assert!((v - 0.4).abs() < 1e-6, "restored {v}");
    unsafe { ferrous_vst3_plugin_destroy(q) };
}

#[test]
fn plugin_without_programs_reports_none() {
    let p = load();
    let mut out = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vst3_plugin_programs_json(p, &mut out) },
        FERROUS_VST3_OK
    );
    let v: serde_json::Value = serde_json::from_str(&take(out)).unwrap();
    assert!(v["param_id"].is_null(), "{v}");
    assert_eq!(v["current"], -1);
    assert!(v["programs"].as_array().unwrap().is_empty());
    assert_eq!(
        unsafe { ferrous_vst3_plugin_set_program(p, 0) },
        FERROUS_VST3_E_NOT_FOUND
    );
    unsafe { ferrous_vst3_plugin_destroy(p) };
}

#[test]
fn editor_calls_before_open_fail_cleanly() {
    let p = load();
    assert_eq!(unsafe { ferrous_vst3_editor_is_open(p) }, 0);
    assert_eq!(unsafe { ferrous_vst3_editor_can_resize(p) }, 0);
    let mut size = FerrousVst3Size::default();
    assert_eq!(
        unsafe { ferrous_vst3_editor_get_size(p, &mut size) },
        FERROUS_VST3_E_STATE
    );
    assert_eq!(
        unsafe { ferrous_vst3_editor_set_size(p, 100, 100, ptr::null_mut()) },
        FERROUS_VST3_E_STATE
    );
    assert_eq!(
        unsafe { ferrous_vst3_editor_set_dpi_scale(p, 2.0) },
        FERROUS_VST3_E_STATE
    );
    assert_eq!(
        unsafe { ferrous_vst3_editor_close(p) },
        FERROUS_VST3_E_STATE
    );

    // Opening: unsupported off Windows; on Windows the test plugin has no view.
    let mut fake_window = 0u8;
    let code = unsafe {
        ferrous_vst3_editor_open(
            p,
            ptr::addr_of_mut!(fake_window).cast(),
            1.0,
            None,
            ptr::null_mut(),
            &mut size,
        )
    };
    if cfg!(windows) {
        assert_eq!(code, FERROUS_VST3_E_EDITOR);
    } else {
        assert_eq!(code, FERROUS_VST3_E_UNSUPPORTED);
    }
    assert_eq!(unsafe { ferrous_vst3_editor_is_open(p) }, 0);
    unsafe { ferrous_vst3_plugin_destroy(p) };
}

#[test]
fn null_handles_and_strings_are_safe() {
    unsafe {
        ferrous_vst3_plugin_destroy(ptr::null_mut());
        ferrous_vst3_string_free(ptr::null_mut());
        assert_eq!(
            ferrous_vst3_plugin_set_param(ptr::null_mut(), 0, 0.0),
            FERROUS_VST3_E_INVALID
        );
        assert_eq!(
            ferrous_vst3_plugin_params_json(ptr::null_mut(), ptr::null_mut()),
            FERROUS_VST3_E_INVALID
        );
        assert_eq!(
            ferrous_vst3_editor_close(ptr::null_mut()),
            FERROUS_VST3_E_INVALID
        );
        assert_eq!(ferrous_vst3_editor_is_open(ptr::null_mut()), 0);
    }
    assert!(last_error().is_some());
}
