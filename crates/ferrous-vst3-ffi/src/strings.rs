//! UTF-8 `char*` helpers.
//!
//! Every string the ABI *returns* is allocated by Rust (`CString`) and must be released with
//! `ferrous_vst3_string_free`, never `free()`. Every string it *accepts* is borrowed for the
//! call only and must be NUL-terminated UTF-8 owned by the caller.

use std::ffi::{c_char, CStr, CString};

use crate::error::{fail, FerrousVst3Code, FERROUS_VST3_E_INVALID, FERROUS_VST3_OK};

/// Borrows a caller-owned, NUL-terminated UTF-8 string.
///
/// # Safety
/// `ptr` must be null or a NUL-terminated buffer valid for the call.
pub unsafe fn input_str<'a>(ptr: *const c_char) -> Result<&'a str, FerrousVst3Code> {
    if ptr.is_null() {
        return Err(fail(FERROUS_VST3_E_INVALID, "null string pointer"));
    }
    // SAFETY: caller guarantees a NUL-terminated string for the call.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map_err(|_| fail(FERROUS_VST3_E_INVALID, "string is not valid UTF-8"))
}

/// Writes a Rust-owned copy of `value` to `*out` (null on failure).
///
/// # Safety
/// `out` must be null or writable storage for one `char*`.
pub unsafe fn write_string(out: *mut *mut c_char, value: &str) -> FerrousVst3Code {
    if out.is_null() {
        return fail(FERROUS_VST3_E_INVALID, "null output string pointer");
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    // Plugin-provided names may contain NUL; drop them rather than fail.
    let cleaned: String = value.chars().filter(|c| *c != '\0').collect();
    match CString::new(cleaned) {
        Ok(c) => {
            // SAFETY: out is non-null and writable.
            unsafe { *out = c.into_raw() };
            FERROUS_VST3_OK
        }
        Err(_) => fail(FERROUS_VST3_E_INVALID, "string contains a NUL byte"),
    }
}

/// Serialises `value` as JSON into `*out`.
///
/// # Safety
/// `out` must be null or writable storage for one `char*`.
pub unsafe fn write_json<T: serde::Serialize>(out: *mut *mut c_char, value: &T) -> FerrousVst3Code {
    match serde_json::to_string(value) {
        // SAFETY: forwarded contract.
        Ok(s) => unsafe { write_string(out, &s) },
        Err(e) => fail(FERROUS_VST3_E_INVALID, format!("json: {e}")),
    }
}
