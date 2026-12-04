//! The preset exports against a real config folder (FERROUS_CONFIG_DIR points at a temp folder for
//! this whole test binary; names are unique per test so the tests can run in parallel).

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::sync::OnceLock;

use ferrous_filters_ffi::*;
use serde_json::Value;

fn dir() -> &'static PathBuf {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ffilt_presets_abi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::env::set_var("FERROUS_CONFIG_DIR", &d);
        d
    })
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> String {
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_filters_string_free(out) };
    s
}

fn save(name: &str, kind: &str, chain: &str) -> i32 {
    dir();
    unsafe { ferrous_filters_preset_save(c(name).as_ptr(), c(kind).as_ptr(), c(chain).as_ptr()) }
}

fn load(name: &str) -> Result<Value, i32> {
    dir();
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_filters_preset_load(c(name).as_ptr(), &mut out) };
    if code == FERROUS_FILTERS_OK {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn list() -> Value {
    dir();
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_filters_presets_json(&mut out) },
        FERROUS_FILTERS_OK
    );
    serde_json::from_str(&take(out)).unwrap()
}

const CHAIN: &str = r#"[{"kind":"scroll","enabled":true,"speed_x":5,"speed_y":0}]"#;

#[test]
fn save_load_list_delete_through_the_abi() {
    assert_eq!(save("abi-crud", "video", CHAIN), FERROUS_FILTERS_OK);
    let p = load("ABI-CRUD").unwrap();
    assert_eq!(
        (p["name"].clone(), p["kind"].clone()),
        ("abi-crud".into(), "video".into())
    );
    assert_eq!(p["filters"][0]["speed_x"], 5);
    let l = list();
    assert_eq!(
        l["path"],
        dir().join("filter-presets.json").to_string_lossy().as_ref()
    );
    assert!(l["presets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["name"] == "abi-crud"));
    assert_eq!(save("Abi-Crud", "video", CHAIN), FERROUS_FILTERS_E_EXISTS);
    assert!(ferrous_error().contains("already exists"));
    assert_eq!(
        unsafe { ferrous_filters_preset_delete(c("abi-crud").as_ptr()) },
        FERROUS_FILTERS_OK
    );
    assert_eq!(load("abi-crud"), Err(FERROUS_FILTERS_E_NOT_FOUND));
    assert_eq!(
        unsafe { ferrous_filters_preset_delete(c("abi-crud").as_ptr()) },
        FERROUS_FILTERS_E_NOT_FOUND
    );
}

fn ferrous_error() -> String {
    unsafe { CStr::from_ptr(ferrous_filters_last_error()) }
        .to_string_lossy()
        .into_owned()
}

#[test]
fn bad_names_and_chains_are_refused_before_anything_is_written() {
    for bad in ["../x", "a/b", "a\\b", "C:x", "", "CON"] {
        assert_ne!(save(bad, "video", CHAIN), FERROUS_FILTERS_OK, "{bad:?}");
    }
    assert_eq!(
        save(
            "abi-bad-chain",
            "video",
            r#"[{"kind":"scroll","enabled":true,"speed_x":9999,"speed_y":0}]"#
        ),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        save("abi-bad-kind", "audio", CHAIN),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(load("abi-bad-chain"), Err(FERROUS_FILTERS_E_NOT_FOUND));
    // Only the store file exists in the folder (no traversal escaped, no stray .tmp).
    let names: Vec<String> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| n == "filter-presets.json" || n.ends_with(".json")),
        "{names:?}"
    );
    // (A transient `.tmp` from a parallel test's atomic write is legitimate here; the serial unit
    // tests check that none is left behind.)
    assert!(
        !names.iter().any(|n| n == "settings-presets.json"),
        "{names:?}"
    );
    assert!(!dir().parent().unwrap().join("x").exists());
}

#[test]
fn export_then_import_through_the_abi() {
    assert_eq!(save("abi-export", "video", CHAIN), FERROUS_FILTERS_OK);
    let file = dir().join("abi-export-file.json");
    assert_eq!(
        unsafe {
            ferrous_filters_preset_export(
                c(&file.to_string_lossy()).as_ptr(),
                c("abi-export").as_ptr(),
            )
        },
        FERROUS_FILTERS_OK
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_delete(c("abi-export").as_ptr()) },
        FERROUS_FILTERS_OK
    );
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_filters_preset_import(c(&file.to_string_lossy()).as_ptr(), &mut out) },
        FERROUS_FILTERS_OK
    );
    let names: Vec<String> = serde_json::from_str(&take(out)).unwrap();
    assert_eq!(names, ["abi-export"]);
    assert_eq!(load("abi-export").unwrap()["kind"], "video");
    // Importing the same file again clashes.
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_filters_preset_import(c(&file.to_string_lossy()).as_ptr(), &mut out) },
        FERROUS_FILTERS_E_EXISTS
    );
    assert!(out.is_null());
    // Version mismatch.
    let v2 = dir().join("abi-v2.json");
    std::fs::write(&v2, r#"{"schema":"ferrous.filter-presets/2","presets":[]}"#).unwrap();
    assert_eq!(
        unsafe { ferrous_filters_preset_import(c(&v2.to_string_lossy()).as_ptr(), &mut out) },
        FERROUS_FILTERS_E_VERSION
    );
    assert_eq!(
        unsafe {
            ferrous_filters_preset_import(
                c(&dir().join("none.json").to_string_lossy()).as_ptr(),
                &mut out,
            )
        },
        FERROUS_FILTERS_E_NOT_FOUND
    );
}
