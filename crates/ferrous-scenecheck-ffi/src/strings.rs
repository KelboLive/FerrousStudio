//! UTF-8 `char*` helpers.
//!
//! Every string the ABI *returns* is allocated by Rust (`CString`) and must be released with
//! `ferrous_scenecheck_string_free`, never `free()`. Every string it *accepts* is borrowed for the
//! call only and must be NUL-terminated UTF-8 owned by the caller.

use std::ffi::{c_char, CStr, CString};

use crate::error::{
    fail, FerrousScenecheckCode, FERROUS_SCENECHECK_E_INVALID, FERROUS_SCENECHECK_OK,
};

/// Writes a Rust-owned copy of `value` to `*out` (null on failure).
///
/// # Safety
/// `out` must be null or writable storage for one `char*`.
pub unsafe fn write_string(out: *mut *mut c_char, value: &str) -> FerrousScenecheckCode {
    if out.is_null() {
        return fail(FERROUS_SCENECHECK_E_INVALID, "null output string pointer");
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    // Labels and messages may contain NUL; drop them rather than fail.
    let cleaned: String = value.chars().filter(|c| *c != '\0').collect();
    match CString::new(cleaned) {
        Ok(c) => {
            // SAFETY: out is non-null and writable.
            unsafe { *out = c.into_raw() };
            FERROUS_SCENECHECK_OK
        }
        Err(_) => fail(FERROUS_SCENECHECK_E_INVALID, "string contains a NUL byte"),
    }
}

/// Borrows a NUL-terminated UTF-8 argument. Null, non-UTF-8 and over-`max` text are errors.
///
/// # Safety
/// `ptr` must be null or a NUL-terminated string valid for the call.
pub unsafe fn input_str<'a>(
    ptr: *const c_char,
    what: &str,
    max: usize,
) -> Result<&'a str, FerrousScenecheckCode> {
    if ptr.is_null() {
        return Err(fail(
            FERROUS_SCENECHECK_E_INVALID,
            format!("{what} is null"),
        ));
    }
    // SAFETY: non-null and NUL-terminated per the contract.
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    if bytes.len() > max {
        return Err(fail(
            crate::error::FERROUS_SCENECHECK_E_TOO_LARGE,
            format!("{what} is over the {max}-byte limit"),
        ));
    }
    std::str::from_utf8(bytes).map_err(|_| {
        fail(
            FERROUS_SCENECHECK_E_INVALID,
            format!("{what} is not valid UTF-8"),
        )
    })
}
