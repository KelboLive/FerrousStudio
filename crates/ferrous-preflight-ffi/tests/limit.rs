//! The open-run cap, in its own process so other tests' runs do not count against it.

use std::ffi::{c_char, CStr, CString};
use std::ptr;

use ferrous_preflight_ffi::*;

#[test]
fn too_many_open_runs_are_refused() {
    let c = CString::new(r#"{"checks":["obs_host"]}"#).unwrap();
    let mut hs = Vec::new();
    loop {
        let h = unsafe { ferrous_preflight_start(c.as_ptr(), None, ptr::null_mut()) };
        if h.is_null() {
            break;
        }
        hs.push(h);
        assert!(hs.len() <= 64, "the cap never triggered");
    }
    assert_eq!(hs.len(), 64);
    let e = unsafe { CStr::from_ptr(ferrous_preflight_last_error()) }
        .to_string_lossy()
        .into_owned();
    assert!(e.contains("too many"), "{e}");
    for h in hs {
        unsafe { ferrous_preflight_free(h) };
    }
    // room again
    let h = unsafe { ferrous_preflight_start(c.as_ptr(), None, ptr::null_mut()) };
    assert!(!h.is_null());
    let mut out: *mut c_char = ptr::null_mut();
    let _ = unsafe { ferrous_preflight_result_json(h, &mut out) };
    unsafe { ferrous_preflight_free(h) };
}
