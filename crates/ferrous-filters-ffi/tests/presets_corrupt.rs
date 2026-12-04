//! A damaged store through the exports. Its own test binary, because it owns the config folder.

use std::ffi::{c_char, CStr, CString};

use ferrous_filters_ffi::*;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn err() -> String {
    unsafe { CStr::from_ptr(ferrous_filters_last_error()) }
        .to_string_lossy()
        .into_owned()
}

#[test]
fn a_damaged_store_is_reported_and_left_exactly_as_it_was() {
    let dir = std::env::temp_dir().join(format!("ffilt_presets_corrupt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("FERROUS_CONFIG_DIR", &dir);
    let store = dir.join("filter-presets.json");
    let chain = c(r#"[{"kind":"scroll","enabled":true,"speed_x":5,"speed_y":0}]"#);
    for (text, want) in [
        ("{ this is not json", FERROUS_FILTERS_E_CORRUPT),
        (
            r#"{"schema":"ferrous.filter-presets/9","presets":[]}"#,
            FERROUS_FILTERS_E_VERSION,
        ),
    ] {
        std::fs::write(&store, text).unwrap();
        let mut out: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_filters_presets_json(&mut out) },
            want,
            "{text}"
        );
        assert!(out.is_null());
        assert_eq!(
            unsafe {
                ferrous_filters_preset_save(c("x").as_ptr(), c("video").as_ptr(), chain.as_ptr())
            },
            want
        );
        assert_eq!(
            unsafe { ferrous_filters_preset_load(c("x").as_ptr(), &mut out) },
            want
        );
        assert_eq!(
            unsafe { ferrous_filters_preset_delete(c("x").as_ptr()) },
            want
        );
        assert!(!err().is_empty());
        assert_eq!(
            std::fs::read_to_string(&store).unwrap(),
            text,
            "the damaged store must not be touched"
        );
    }
    assert!(!dir.join("filter-presets.json.tmp").exists());
}
