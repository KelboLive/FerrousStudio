//! UTF-8 `char*` helpers.
//!
//! Every string the ABI *returns* is allocated by Rust (`CString`) and must be released with
//! `ferrous_loudness_string_free`, never `free()`. Every string it *accepts* is borrowed for the
//! call only and must be NUL-terminated UTF-8 owned by the caller.

use std::ffi::{c_char, CString};

use crate::error::{fail, FerrousLoudnessCode, FERROUS_LOUDNESS_E_INVALID, FERROUS_LOUDNESS_OK};

/// Writes a Rust-owned copy of `value` to `*out` (null on failure).
///
/// # Safety
/// `out` must be null or writable storage for one `char*`.
pub unsafe fn write_string(out: *mut *mut c_char, value: &str) -> FerrousLoudnessCode {
    if out.is_null() {
        return fail(FERROUS_LOUDNESS_E_INVALID, "null output string pointer");
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    // Labels and messages may contain NUL; drop them rather than fail.
    let cleaned: String = value.chars().filter(|c| *c != '\0').collect();
    match CString::new(cleaned) {
        Ok(c) => {
            // SAFETY: out is non-null and writable.
            unsafe { *out = c.into_raw() };
            FERROUS_LOUDNESS_OK
        }
        Err(_) => fail(FERROUS_LOUDNESS_E_INVALID, "string contains a NUL byte"),
    }
}
